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

use super::cross_root::{RelaySource, RoomRelay, outgoing, related_id, session_target};
use super::send::{PreparedAgentSend, PreparedSend};
use super::session_tools::qualify_resource_uri;
use super::*;
use maka_agent_api::contract::cross_root::{Action, CrossRootAttachment, MAX_HOPS, Operation};
use maka_agent_facts::{
    attachment::{AttachmentRef, StorageRef},
    durable::{RequestSpec, RunOwner, UnixMillis},
    input::{RunInput, SessionReferenceKind, extract_room_session_references},
    message::RootSourceMessage,
    read::ResourceAddress,
    room::{PublishedEvidence, RoomActor, RoomAuthor, RoomDelivery, RoomMember, RoomMessage},
};
use maka_agent_state::{
    SessionQuiescenceGuard,
    artifacts::{ArtifactStore, CopyArtifact, CopySource, PreparedUpload, SessionScope},
    cross_root::Outgoing,
    room::{
        Post, RemoteMemberStatement, RemoveMembersStatement, RoomContextSnapshot, RoomStore,
        lifecycle::RoomHomes,
    },
    session_catalog::promote_to_conversations,
};
use maka_event_log::{
    StoreError,
    writeback::{Prepared, Statement},
};
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_ROOM_AGENT_HOPS: u8 = MAX_HOPS;
const RECENT_CONTEXT_MESSAGES: u32 = 6;

impl Owner {
    pub(super) fn message_writer(
        &self,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_event_log::root_store::DataWriter, String> {
        match scope.identity.agent() {
            Some(execution) => {
                let custody = scope.work_custody().ok_or("agent_work_custody_required")?;
                self.store
                    .data_writer_for_work(custody.as_ref(), &execution.session_id)
            }
            None => self.store.data_writer(),
        }
        .map_err(|error| error.to_string())
    }

    pub(crate) fn rooms(&self) -> Result<RoomStore, String> {
        Ok(RoomStore::new(
            self.store
                .data_writer()
                .map_err(|error| error.to_string())?,
            self.run_owner(),
        )
        .with_local_root(&self.data_source.state_domain))
    }

    pub async fn room_state(
        self: &Arc<Self>,
        input: RoomStateRead,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<RoomStateView, String> {
        if input.session_id.starts_with("maka://root/") {
            return self.joined_state(input.session_id, scope).await;
        }
        self.scoped_session(scope, &input.session_id).await?;
        let state = self
            .rooms()?
            .state(&input.session_id)
            .await
            .map_err(|error| error.to_string())?;
        Ok(state.into())
    }

    pub async fn room_core(
        self: &Arc<Self>,
        input: RoomStateRead,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<maka_agent_facts::room::RoomCore, String> {
        if input.session_id.starts_with("maka://root/") {
            let binding = self.joined_room(&input.session_id, scope).await?;
            return self
                .network()?
                .core(&binding.id, maka_agent_state::room::core::CoreRequest::Read)
                .await;
        }
        let session = self.scoped_session(scope, &input.session_id).await?;
        if session.archived {
            return Err("agent_session_unavailable".into());
        }
        let rooms = self.rooms()?;
        if !rooms
            .exists(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        {
            return Err("agent_room_message_required".into());
        }
        rooms
            .core(&input.session_id)
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn room_search(
        self: &Arc<Self>,
        input: RoomSearchRead,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<RoomSearchResult, String> {
        self.scoped_session(scope, &input.session_id).await?;
        let page = self
            .rooms()?
            .search(
                &input.session_id,
                input.query,
                input.limit.unwrap_or(32),
                input.before_sequence,
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(RoomSearchResult {
            items: page
                .items
                .into_iter()
                .map(|m| RoomSearchMatchView {
                    message: m.message.into(),
                    snippet: m.snippet,
                })
                .collect(),
            next_before_sequence: page.next_before_sequence,
        })
    }

    pub async fn room_manage(
        self: &Arc<Self>,
        input: RoomManage,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<RoomManageResult>, String> {
        self.room_manage_mapped(input, operation, scope, |result| result)
            .await
    }

    pub(super) async fn room_manage_mapped<T: serde::Serialize + std::marker::Send + 'static>(
        self: &Arc<Self>,
        input: RoomManage,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        map: impl Fn(RoomManageResult) -> T + std::marker::Send + 'static,
    ) -> Result<NativeMutation<T>, String> {
        if input.session_id.starts_with("maka://root/") {
            return self.manage_joined(input, scope, map).await;
        }
        if matches!(input.action, RoomManageAction::StopMessage { .. })
            && scope.identity.agent().is_some()
        {
            return Err("Only humans can stop Room message tasks".into());
        }
        if matches!(input.action, RoomManageAction::SetDefaultResponder { .. })
            && scope.identity.agent().is_some()
        {
            return Err("Only the Room owner can change its default responder".into());
        }
        let session = self.scoped_session(scope, &input.session_id).await?;
        if session.archived && !matches!(input.action, RoomManageAction::PreviewRemoval) {
            return Err("agent_session_unavailable".into());
        }
        if !self
            .rooms()?
            .exists(&input.session_id)
            .await
            .map_err(|error| error.to_string())?
        {
            return Err("agent_room_message_required".into());
        }
        let writer = self.message_writer(scope)?;
        let room = RoomStore::new(writer.clone(), self.run_owner());
        let actor = scope
            .identity
            .agent()
            .map_or(RoomActor::Human, |execution| RoomActor::Session {
                session_id: execution.session_id.clone(),
            });
        let at = UnixMillis(now().try_into().map_err(|_| "invalid clock")?);

        let add_remote = matches!(&input.action, RoomManageAction::AddRemoteMember { .. });
        match input.action {
            RoomManageAction::AddRemoteMember {
                root_id,
                session_id,
                member_title,
                root_name,
            } => {
                if root_id == self.data_source.state_domain {
                    return Err("Remote Room member must have a different home Root".into());
                }
                let address = ResourceAddress::Session {
                    session_id: session_id.clone(),
                    through: None,
                    before: None,
                }
                .format_qualified(&root_id)?;
                let resolved_root_name = root_name.or_else(|| self.peer_root_name(&root_id));
                let statement = room
                    .remote_member_statement(input.session_id, root_id, session_id, Some(at))
                    .with_metadata(member_title, resolved_root_name);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |changed: bool| {
                            let members = changed.then(|| address.clone()).into_iter().collect();
                            map(RoomManageResult::MembersAdded { added: members })
                        }))
                    })
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::RemoveRemoteMember {
                root_id,
                session_id,
            } => {
                if root_id == self.data_source.state_domain {
                    return Err("Remote Room member must have a different home Root".into());
                }
                let address = ResourceAddress::Session {
                    session_id: session_id.clone(),
                    through: None,
                    before: None,
                }
                .format_qualified(&root_id)?;
                let statement = room.remote_member_statement(
                    input.session_id,
                    root_id,
                    session_id,
                    add_remote.then_some(at),
                );
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |changed: bool| {
                            let members = changed.then(|| address.clone()).into_iter().collect();
                            map(if add_remote {
                                RoomManageResult::MembersAdded { added: members }
                            } else {
                                RoomManageResult::MembersRemoved {
                                    removed: members,
                                    archived: Vec::new(),
                                    promoted: Vec::new(),
                                }
                            })
                        }))
                    })
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::PreviewRemoval => {
                let homes = room
                    .homes(&input.session_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let external_human_count = room
                    .active_guest_count(&input.session_id)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Returned(map(
                    RoomManageResult::RemovalPreview {
                        exclusive_session_ids: homes
                            .members
                            .into_iter()
                            .filter(|member| !member.shared)
                            .map(|member| member.session)
                            .collect(),
                        external_human_count,
                    },
                )))
            }
            RoomManageAction::ReadCore => {
                let core = room
                    .core(&input.session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Returned(map(RoomManageResult::Core {
                    core,
                })))
            }
            RoomManageAction::SetLayout { layout } => {
                if scope.identity.agent().is_some() {
                    return Err("Only the Room owner can change its layout".into());
                }
                let statement = room.set_layout_statement(input.session_id, layout);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |layout| {
                            map(RoomManageResult::LayoutUpdated { layout })
                        }))
                    })
                    .map_err(|e| e.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::SetTopic { topic } => {
                let statement = room.set_topic_statement(input.session_id, topic);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |topic| {
                            map(RoomManageResult::TopicUpdated { topic })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::SetMuted { muted } => {
                if scope.identity.agent().is_some() {
                    return Err("Only humans can mute Room notifications".into());
                }
                let statement = room.set_muted_statement(input.session_id, muted);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |muted| {
                            map(RoomManageResult::MutedUpdated { muted })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::SetDefaultResponder { member_session_id } => {
                if scope.identity.agent().is_some() {
                    return Err("Only the Room owner can change its default responder".into());
                }
                let local_root = &self.data_source.state_domain;
                let normalized = match member_session_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    None => None,
                    Some(raw) => {
                        let (root, id) = session_target(None, raw)?;
                        match root.filter(|root| root != local_root) {
                            Some(root) => Some(
                                ResourceAddress::Session {
                                    session_id: id,
                                    through: None,
                                    before: None,
                                }
                                .format_qualified(&root)?,
                            ),
                            None => Some(id),
                        }
                    }
                };
                let statement = room.set_default_responder_statement(input.session_id, normalized);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |default_responder| {
                            map(RoomManageResult::DefaultResponderUpdated { default_responder })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::AddMembers { member_session_ids } => {
                let mut seen = HashSet::new();
                let deduped: Vec<String> = member_session_ids
                    .into_iter()
                    .filter(|id| seen.insert(id.clone()))
                    .collect();
                for id in &deduped {
                    self.scoped_session(scope, id).await?;
                }
                let statement = room.add_members_statement(input.session_id, deduped, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |added| {
                            map(RoomManageResult::MembersAdded { added })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::RemoveMembers { member_session_ids } => {
                let mut seen = HashSet::new();
                let deduped: Vec<String> = member_session_ids
                    .into_iter()
                    .filter(|id| seen.insert(id.clone()))
                    .collect();
                let mut homes = room
                    .homes(&input.session_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let mut archived = Vec::new();
                let mut ordered = Vec::new();
                let mut guards = Vec::new();
                for member in &mut homes.members {
                    if !seen.contains(&member.session) || member.shared || member.archived {
                        continue;
                    }
                    let id = &member.session;
                    ordered.push(Arc::new(self.runs.ordered(id).await));
                    if self.runs.state().await.busy(id) || self.mcp_projects.has_any_client(id) {
                        return Err("agent_session_busy".into());
                    }
                    let guard = self
                        .durable
                        .quiescence_guard(self.run_owner(), id.clone())
                        .map_err(|error| error.to_string())?;
                    if !self
                        .observe_quiescence_with_repair(&guard)
                        .await?
                        .is_quiescent()
                    {
                        return Err("agent_session_busy".into());
                    }
                    self.titles
                        .cancel_and_wait(id)
                        .await
                        .map_err(|()| "agent_session_change_unknown".to_owned())?;
                    guards.push(guard);
                    archived.push(id.clone());
                    member.archived = true;
                }
                let statement = DetachMembers {
                    remove: room.remove_members_statement(input.session_id, deduped),
                    homes,
                    ordered,
                    guards,
                };
                let change = self
                    .store
                    .prepare_archive_result(archived, now(), &writer, MapStmt(statement, map))
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::React {
                message_id,
                emoji,
                add,
            } => {
                let msg_id_out = message_id.clone();
                let emoji_out = emoji.trim().to_owned();
                let statement =
                    room.react_statement(input.session_id, message_id, actor, emoji, add, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |present| {
                            map(RoomManageResult::ReactionUpdated {
                                message_id: msg_id_out.clone(),
                                emoji: emoji_out.clone(),
                                present,
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::Pin { message_id } => {
                let msg_id_out = message_id.clone();
                let statement = room.pin_statement(input.session_id, message_id, true, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |pinned| {
                            map(RoomManageResult::PinUpdated {
                                message_id: msg_id_out.clone(),
                                pinned,
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::Unpin { message_id } => {
                let msg_id_out = message_id.clone();
                let statement = room.pin_statement(input.session_id, message_id, false, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |pinned| {
                            map(RoomManageResult::PinUpdated {
                                message_id: msg_id_out.clone(),
                                pinned,
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::EditMessage { message_id, text } => {
                let statement =
                    room.edit_message_statement(input.session_id, message_id, actor, text, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |message: RoomMessage| {
                            map(RoomManageResult::MessageUpdated {
                                message: Box::new(message.into()),
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::DeleteMessage { message_id } => {
                let statement =
                    room.delete_message_statement(input.session_id, message_id, actor, at);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |message: RoomMessage| {
                            map(RoomManageResult::MessageUpdated {
                                message: Box::new(message.into()),
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::StopMessage {
                message_id,
                member_session_id,
            } => {
                if let Some(member) = &member_session_id
                    && member.trim().is_empty()
                {
                    return Err("Member session ID must not be empty".into());
                }
                let control_seed =
                    serde_json::to_vec(operation).expect("admitted operation reference");
                let statement = room.stop_message_statement(
                    input.session_id,
                    message_id,
                    member_session_id,
                    control_seed,
                    at,
                );
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(
                            statement,
                            move |res: maka_agent_state::room::StoppedRoomMessage| {
                                map(RoomManageResult::MessageStopped {
                                    message: Box::new(res.message.into()),
                                    retracted: res.retracted,
                                    stopped: res.stopped,
                                    skipped_shared: res.skipped_shared,
                                })
                            },
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::RenameGuestMember {
                membership_id,
                human_display_name,
                agent_title,
            } => {
                let statement = room.rename_guest_member_statement(
                    input.session_id,
                    membership_id,
                    human_display_name,
                    agent_title,
                );
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(
                            statement,
                            move |renamed: maka_agent_state::room::invite::RenamedGuestMember| {
                                map(RoomManageResult::GuestMemberRenamed {
                                    membership_id: renamed.membership_id,
                                    human_display_name: renamed.human_display_name,
                                    agent_title: renamed.agent_title,
                                })
                            },
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::RenameMember {
                root_id,
                session_id,
                display_name,
            } => {
                if root_id.as_deref() == Some(self.data_source.state_domain.as_str()) {
                    return Err("Remote Room member must have a different home Root".into());
                }
                let statement = room.rename_member_statement(
                    input.session_id,
                    root_id,
                    session_id,
                    display_name,
                );
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(
                            statement,
                            move |renamed: maka_agent_state::room::RenamedMember| {
                                map(RoomManageResult::MemberRenamed {
                                    root_id: renamed.root_id,
                                    session_id: renamed.session_id,
                                    display_name: renamed.display_name,
                                    title: renamed.title,
                                })
                            },
                        ))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::SetMemberAvatar {
                target,
                data_base64,
            } => {
                if scope.identity.agent().is_some() {
                    return Err("Only humans can update Room member avatars".into());
                }
                let home_target = home_avatar_target(&target)?;
                let run_owner = self.run_owner();
                let room_session = input.session_id.clone();
                let created_at = u64::try_from(at.0).map_err(|_| "invalid clock")?;
                let (avatar_id, prepared) = tokio::task::spawn_blocking(move || {
                    let raw = super::room_avatar::decode_avatar_base64(&data_base64)?;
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
                let target_out = target;
                let statement = room.set_home_avatar_statement(
                    input.session_id,
                    home_target,
                    Some(avatar_id),
                    Some(prepared),
                );
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |avatar_id: Option<String>| {
                            map(RoomManageResult::MemberAvatarUpdated {
                                target: target_out.clone(),
                                avatar_id,
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::ClearMemberAvatar { target } => {
                if scope.identity.agent().is_some() {
                    return Err("Only humans can update Room member avatars".into());
                }
                let home_target = home_avatar_target(&target)?;
                let target_out = target;
                let statement =
                    room.set_home_avatar_statement(input.session_id, home_target, None, None);
                let change = writer
                    .prepare_result(move |_| {
                        Ok(MapStmt(statement, move |avatar_id: Option<String>| {
                            map(RoomManageResult::MemberAvatarUpdated {
                                target: target_out.clone(),
                                avatar_id,
                            })
                        }))
                    })
                    .map_err(|error| error.to_string())?;
                Ok(NativeMutation::Computed { change })
            }
            RoomManageAction::AttachGuestAgent { .. }
            | RoomManageAction::DetachGuestAgent { .. }
            | RoomManageAction::SetGuestAgent { .. } => {
                Err("Setting a guest agent is only supported in a joined Room".into())
            }
        }
    }

    pub(super) async fn caller_room_hop(
        &self,
        caller: &ExecutionIdentity,
        room_id: Option<&str>,
    ) -> Result<Option<u8>, String> {
        if caller.is_automation() {
            return Ok(None);
        }
        let view = self
            .session_run(&caller.session_id, caller.run_id)
            .await?
            .filter(|view| view.spec.turn_id == caller.turn_id)
            .ok_or("agent_calling_run_unavailable")?;
        let mut latest_hop = None;
        let record_source =
            |source: &RootSourceMessage, latest: &mut Option<u8>| match &source.message.origin {
                Some(MessageOrigin::Room {
                    root_id,
                    session_id,
                    author,
                    hop_count,
                    ..
                }) if root_id.is_some()
                    || matches!(
                        author,
                        RoomAuthor::Remote { .. }
                            | RoomAuthor::RemoteHuman { .. }
                            | RoomAuthor::GuestAgent { .. }
                            | RoomAuthor::GuestHuman { .. }
                    )
                    || room_id.is_none_or(|room| room == session_id) =>
                {
                    *latest = Some(hop_count.unwrap_or(0));
                }
                Some(
                    MessageOrigin::CrossRoot { hop_count, .. }
                    | MessageOrigin::Session {
                        hop_count: Some(hop_count),
                        ..
                    },
                ) => *latest = Some(*hop_count),
                _ => {}
            };
        if let Ok(raw) = self
            .durable
            .content(view.run, view.spec.input.clone())
            .await
            && let Ok(RunInput::Message {
                source_messages, ..
            }) = serde_json::from_slice::<RunInput>(&raw)
        {
            for source in &source_messages {
                record_source(source, &mut latest_hop);
            }
        }
        // Also scan steering messages consumed mid-run (chronological by StepId) so steered
        // Agent-to-Agent mentions increment the hop counter and steered human mentions reset it.
        for step_ref in view.steps.values() {
            let Ok(step_bytes) = self.durable.content(view.run, step_ref.clone()).await else {
                continue;
            };
            let Ok(step_spec) = serde_json::from_slice::<RequestSpec>(&step_bytes) else {
                continue;
            };
            for steer_ref in &step_spec.steering {
                let Ok(steer_bytes) = self.durable.content(view.run, steer_ref.clone()).await
                else {
                    continue;
                };
                if let Ok(source) = serde_json::from_slice::<RootSourceMessage>(&steer_bytes) {
                    record_source(&source, &mut latest_hop);
                }
            }
        }
        if let Some(ext_steer) = view.external.as_ref().and_then(|t| t.steering.as_ref())
            && let Ok(spec_bytes) = self
                .durable
                .content(view.run, ext_steer.descriptor.clone())
                .await
            && let Ok(spec) = serde_json::from_slice::<
                maka_agent_state::external_steering::ExternalSteeringSpec,
            >(&spec_bytes)
        {
            for src in &spec.sources {
                if let Ok(src_bytes) = self.durable.content(view.run, src.source.clone()).await
                    && let Ok(source) = serde_json::from_slice::<RootSourceMessage>(&src_bytes)
                {
                    record_source(&source, &mut latest_hop);
                }
            }
        }
        Ok(latest_hop)
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve_room_attachments(
        &self,
        room_id: &str,
        ids: &[String],
        operation: &maka_plugin_core::operation::RecoveryRef,
        at: u64,
        scope: &maka_capabilities::call::Scope,
        artifacts: &ArtifactStore,
        forbid_incognito_sources: bool,
    ) -> Result<
        (
            Option<Vec<AttachmentRef>>,
            Vec<CopySource>,
            Vec<CopyArtifact>,
        ),
        String,
    > {
        let copy_prefix = format!("{}_room_att", self.operation_id(operation));
        self.prepare_message_attachments(
            room_id,
            ids.to_vec(),
            scope,
            &copy_prefix,
            at,
            artifacts,
            forbid_incognito_sources,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_room_wake(
        self: &Arc<Self>,
        target: &str,
        input: &Send,
        message: MessageInput,
        origin: &MessageOrigin,
        key: &str,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<PreparedSend, String> {
        let delivery = input.delivery.unwrap_or(SendDelivery::Steer);
        let prepare = |delivery, message: MessageInput| {
            let send = Send {
                session_id: target.to_owned(),
                message: message.text.clone(),
                attachments: Vec::new(),
                quotes: Vec::new(),
                stage_context: input.stage_context.clone(),
                backend: None,
                delivery: Some(delivery),
                expected_run_id: None,
                on_complete: input.on_complete,
                mentions: Vec::new(),
                reply_to: None,
            };
            self.prepare_agent_send(
                send,
                message,
                Some(origin.clone()),
                key,
                operation,
                scope,
                None,
            )
        };
        if matches!(delivery, SendDelivery::Queue) {
            return prepare(delivery, message).await;
        }
        let admission = prepare(delivery, message.clone()).await?;
        if matches!(
            admission,
            PreparedSend::Returned(SendResult::Rejected {
                reason: SendRejection::TurnStopped,
                ..
            })
        ) && self
            .latest_session_run(target)
            .await?
            .is_none_or(|view| view.terminal.is_some())
        {
            return prepare(SendDelivery::Queue, message).await;
        }
        Ok(admission)
    }

    pub(super) async fn send_room(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
    ) -> Result<NativeMutation<SendResult>, String> {
        self.send_room_relay(input, operation, scope, None).await
    }

    pub(super) async fn send_room_relay(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        relay: Option<RoomRelay>,
    ) -> Result<NativeMutation<SendResult>, String> {
        self.send_room_relay_with_scheduled(input, operation, scope, relay, None)
            .await
    }

    pub(super) async fn send_scheduled_room_message(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        message_id: String,
    ) -> Result<SendResult, String> {
        match self
            .send_room_relay_with_scheduled(input, operation, scope, None, Some(message_id))
            .await?
        {
            NativeMutation::Returned(result) => Ok(result),
            _ => Err("agent_room_scheduled_commit_missing".into()),
        }
    }

    async fn send_room_relay_with_scheduled(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        relay: Option<RoomRelay>,
        scheduled_message_id: Option<String>,
    ) -> Result<NativeMutation<SendResult>, String> {
        let scheduled = scheduled_message_id.is_some();
        let (writer, statement) = self
            .prepare_room_post(input, operation, scope, relay, scheduled_message_id)
            .await?;
        if scheduled {
            let result =
                writer
                    .write(statement)
                    .await
                    .map_err(|error| match error.underlying() {
                        StoreError::InvalidTransition(reason)
                            if reason == "Chat is not mounted in this Room" =>
                        {
                            "agent_room_chat_not_mounted".to_owned()
                        }
                        _ => error.to_string(),
                    })?;
            return Ok(NativeMutation::Returned(result));
        }
        let change = writer
            .prepare_result(|_| Ok(statement))
            .map_err(|error| error.to_string())?;
        Ok(NativeMutation::Computed { change })
    }

    async fn prepare_room_post(
        self: &Arc<Self>,
        mut input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        mut relay: Option<RoomRelay>,
        scheduled_message_id: Option<String>,
    ) -> Result<(maka_event_log::root_store::DataWriter, RoomPost), String> {
        let session = self.scoped_session(scope, &input.session_id).await?;
        if session.archived {
            return Err("agent_session_unavailable".into());
        }
        if !input.quotes.is_empty() {
            return Err("agent_room_quotes_unsupported".into());
        }
        if input.backend.is_some() {
            return Err("agent_room_has_no_backend".into());
        }
        if input.expected_run_id.is_some() {
            return Err("agent_room_expected_run_unsupported".into());
        }
        if input.message.trim().is_empty()
            && input.attachments.is_empty()
            && relay.as_ref().is_none_or(|r| r.uploads.is_empty())
        {
            return Err("agent_message_invalid".into());
        }
        let writer = self.message_writer(scope)?;
        let room = RoomStore::new(writer.clone(), self.run_owner());
        let reference = serde_json::to_vec(operation).expect("admitted operation reference");
        let scheduled = scheduled_message_id.is_some();
        let message_id = match scheduled_message_id {
            Some(message_id) => message_id,
            None => maka_operation_id::room_post(&input.session_id, &reference)
                .ok_or("agent_session_unavailable")?,
        };
        let caller_agent = scope.identity.agent();
        let author = if scheduled {
            RoomAuthor::Scheduled
        } else {
            match &relay {
                Some(relay) => relay.author.clone(),
                None => caller_agent.map_or(RoomAuthor::Human, |execution| RoomAuthor::Session {
                    execution: execution.clone(),
                }),
            }
        };

        if !matches!(
            relay.as_ref().map(|r| &r.source),
            Some(RelaySource::Member(_))
        ) {
            for reference in extract_room_session_references(&input.message) {
                if reference.kind == SessionReferenceKind::Conversation
                    && reference.explicit_mention
                    && reference.session_id != input.session_id
                {
                    input.mentions.push(reference.session_id);
                }
            }
        }
        let local_root = &self.data_source.state_domain;
        let mut seen = HashSet::new();
        let mut remote = Vec::new();
        let mut local = Vec::new();
        for mention in std::mem::take(&mut input.mentions) {
            let (root, id) = session_target(None, &mention)?;
            match root.filter(|root| root != local_root) {
                Some(root) if seen.insert((Some(root.clone()), id.clone())) => {
                    remote.push((root, id))
                }
                None if seen.insert((None, id.clone())) => local.push(id),
                _ => {}
            }
        }
        // A draft or an old window can still name an earlier check of a plan.
        let own = caller_agent
            .and_then(|execution| local.iter().position(|id| *id == execution.session_id))
            .map(|index| local.remove(index));
        input.mentions = room
            .seats(&input.session_id, local)
            .await
            .map_err(|error| error.to_string())?;
        input.mentions.extend(own);
        let is_human_author = matches!(
            author,
            RoomAuthor::Human | RoomAuthor::GuestHuman { .. } | RoomAuthor::RemoteHuman { .. }
        );
        let is_guest_human = matches!(author, RoomAuthor::GuestHuman { .. });
        let mut default_responder_target: Option<String> = None;
        let mut default_local_target: Option<String> = None;
        let mut default_remote_target: Option<(String, String)> = None;
        if is_human_author
            && !relay.as_ref().is_some_and(|r| r.chat_only)
            && input.mentions.is_empty()
            && remote.is_empty()
            && input.reply_to.is_none()
            && let Some(default_target) = room
                .active_default_responder(&input.session_id)
                .await
                .map_err(|error| error.to_string())?
        {
            let (root, id) = session_target(None, &default_target)?;
            match root.filter(|root| root != local_root) {
                Some(root) => {
                    if !is_guest_human {
                        default_responder_target = Some(default_target);
                        default_remote_target = Some((root, id));
                    }
                }
                None => {
                    default_responder_target = Some(id.clone());
                    default_local_target = Some(id);
                }
            }
        }
        let has_remote_wake = !remote.is_empty() || default_remote_target.is_some();
        let has_local_wake = !input.mentions.is_empty() || default_local_target.is_some();
        let at = now();
        let artifacts = ArtifactStore::new(writer.clone());
        let relay_uploads = relay
            .as_mut()
            .map(|r| std::mem::take(&mut r.uploads))
            .unwrap_or_default();
        let relay_refs = relay
            .as_mut()
            .map(|r| std::mem::take(&mut r.attachment_refs))
            .unwrap_or_default();
        let (attachment_refs, sources, room_copies, attachment_digests) =
            if !relay_uploads.is_empty() {
                let digests: Vec<String> = relay_uploads
                    .iter()
                    .map(|u| u.digest().to_owned())
                    .collect();
                (Some(relay_refs), Vec::new(), Vec::new(), digests)
            } else {
                let (refs, sources, copies) = self
                    .resolve_room_attachments(
                        &input.session_id,
                        &input.attachments,
                        operation,
                        at,
                        scope,
                        &artifacts,
                        has_remote_wake,
                    )
                    .await?;
                let digests: Vec<String> = sources
                    .iter()
                    .map(|s| s.record().payload.digest.clone())
                    .collect();
                (refs, sources, copies, digests)
            };
        let mut published_evidence = Vec::new();
        let mut remote_attachments = Vec::new();
        if let Some(attachments) = &attachment_refs {
            for (index, (attachment, digest)) in
                attachments.iter().zip(&attachment_digests).enumerate()
            {
                let StorageRef::SessionFile {
                    session_id,
                    relative_path,
                } = &attachment.storage_ref
                else {
                    unreachable!("Room attachments are durable Session copies");
                };
                let uri = ResourceAddress::SessionAttachment {
                    session_id: session_id.clone(),
                    attachment_id: relative_path.clone(),
                }
                .format_qualified(local_root)?;
                published_evidence.push(PublishedEvidence {
                    uri,
                    name: attachment.name.clone(),
                    digest: digest.clone(),
                    bytes: attachment.bytes,
                });
                remote_attachments.push(CrossRootAttachment {
                    key: format!("att_{index}"),
                    source_artifact_id: relative_path.clone(),
                    name: attachment.name.clone(),
                    mime_type: attachment.mime_type.clone(),
                    bytes: attachment.bytes,
                    digest: digest.clone(),
                });
            }
        }
        let mut content: MessageInput = input.message.clone().into();
        content.attachments = attachment_refs;
        content.stage_context = input.stage_context.clone();

        let replied = match &input.reply_to {
            Some(id) => Some(
                room.get(&input.session_id, id)
                    .await
                    .map_err(|error| error.to_string())?
                    .ok_or("agent_room_reply_unavailable")?,
            ),
            None => None,
        };

        // Only inspect durable steps for Agent-to-Agent hop count when this post actually wakes recipients.
        let hop_count = if !has_local_wake && !has_remote_wake {
            None
        } else if let Some(relay) = &relay {
            Some(relay.hop)
        } else {
            match caller_agent {
                None => Some(0),
                Some(execution) => Some(
                    self.caller_room_hop(execution, Some(&input.session_id))
                        .await?
                        .map_or(1, |prev| prev.saturating_add(1)),
                ),
            }
        };
        let hop_limit_exceeded = hop_count.is_some_and(|h| h > MAX_ROOM_AGENT_HOPS);

        // Fetch compact Room context once so every mentioned Agent wakes up already oriented.
        // Never fetch or export Room history across Roots for incognito Rooms.
        let is_incognito = session.configuration.incognito;
        let context_snapshot = if has_local_wake || (has_remote_wake && !is_incognito) {
            let mut extra = input.mentions.clone();
            if let Some(target) = &default_local_target {
                extra.push(target.clone());
            }
            if let Some(exec) = caller_agent {
                extra.push(exec.session_id.clone());
            }
            if let Some(replied) = &replied
                && let RoomAuthor::Session { execution } = &replied.author
            {
                extra.push(execution.session_id.clone());
            }
            Some(
                room.context_snapshot(&input.session_id, RECENT_CONTEXT_MESSAGES, extra)
                    .await
                    .map_err(|error| error.to_string())?,
            )
        } else {
            None
        };

        let names: HashMap<&str, &RoomMember> = context_snapshot
            .as_ref()
            .map(|snap| {
                snap.members
                    .iter()
                    .map(|m| (m.session_id.as_str(), m))
                    .collect()
            })
            .unwrap_or_default();

        let mut base_forwarded = content.clone();
        base_forwarded.display_text = Some(input.message.clone());
        if let Some(replied) = &replied {
            let replied_author = match &replied.author {
                RoomAuthor::Session { execution } => names
                    .get(execution.session_id.as_str())
                    .map(|m| format!("{} ({})", m.title, execution.session_id))
                    .unwrap_or_else(|| execution.session_id.clone()),
                author => author.to_string(),
            };
            let quote_text = if replied.deleted_at.is_some() {
                "[Deleted message]".to_owned()
            } else if !replied.content.text.trim().is_empty() {
                replied.content.text.clone()
            } else if let Some(atts) = &replied.content.attachments
                && !atts.is_empty()
            {
                let att_list = atts
                    .iter()
                    .map(|a| format_room_attachment_ref(&input.session_id, a))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[Attachments: {att_list}]")
            } else {
                String::new()
            };
            if !quote_text.is_empty() {
                base_forwarded.quotes = Some(vec![maka_agent_facts::input::QuoteRef {
                    transcript: None,
                    text: quote_text,
                    label: Some(format!("Reply to {replied_author} · {}", replied.id)),
                    source_turn_id: None,
                    source_snapshot: None,
                    source_message_id: Some(replied.id.clone()),
                    source: None,
                    note: None,
                    is_reply: false,
                }]);
            }
        }

        let origin = MessageOrigin::Room {
            root_id: None,
            session_id: input.session_id.clone(),
            message_id: message_id.clone(),
            author: author.clone(),
            reply_to: input.reply_to.clone(),
            mentions: input.mentions.clone(),
            hop_count,
        };
        // Room mentions default to Steer (injecting cleanly at the next step boundary without
        // aborting in-flight tool work), matching direct conversations so long-running Agents stay
        // responsive in collaborative Rooms. Callers may pass Queue to wait until the active turn ends.
        let effective_delivery = input.delivery.unwrap_or(SendDelivery::Steer);

        let local_wake_targets: Vec<String> = input
            .mentions
            .iter()
            .chain(default_local_target.iter())
            .cloned()
            .collect();
        let mut deliveries = Vec::with_capacity(local_wake_targets.len());
        let mut targets = Vec::with_capacity(local_wake_targets.len());
        let room_title = session.configuration.title.clone();
        let room_workspace = session.configuration.workspace.path.clone();

        let chat_only = relay.as_ref().is_some_and(|r| r.chat_only);
        for target in &local_wake_targets {
            if chat_only {
                deliveries.push(RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason: "agent_room_chat_only".into(),
                });
                continue;
            }
            if caller_agent.is_some_and(|exec| exec.session_id == *target) {
                deliveries.push(RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason: "agent_room_self_mention".into(),
                });
                continue;
            }
            if hop_limit_exceeded {
                deliveries.push(RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason: "agent_room_hop_limit_reached".into(),
                });
                continue;
            }
            if target.starts_with("guest_agent_")
                || target.starts_with("guest_human_")
                || target == "human"
            {
                continue;
            }
            // Pre-flight check: reject targets whose explicit tool allowlist forbids SessionSend
            // so we don't burn tokens waking an Agent that cannot post back to the Room.
            if let Ok(target_session) = self.scoped_session(scope, target).await
                && let Some(allowed) = &target_session.configuration.tools
                && !allowed.iter().any(|t| t == "SessionSend")
            {
                deliveries.push(RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason: "agent_room_reply_tool_unavailable".into(),
                });
                continue;
            }

            let admission = async {
                let key = self.send_key(operation, target);
                let copies: Vec<_> = sources
                    .iter()
                    .enumerate()
                    .map(|(index, source)| {
                        CopyArtifact::new(
                            source.clone(),
                            SessionScope {
                                owner: self.run_owner(),
                                session: target.clone(),
                            },
                            format!("{key}_attachment_{index}"),
                            at,
                        )
                    })
                    .collect();
                let target_uploads: Vec<PreparedUpload> = relay_uploads
                    .iter()
                    .map(|upload| {
                        upload
                            .clone_for_session(target.clone(), at)
                            .map_err(|e| e.to_string())
                    })
                    .collect::<Result<_, _>>()?;
                let mut forwarded = base_forwarded.clone();
                if let Some(snap) = &context_snapshot {
                    let envelope = build_room_context_envelope(
                        &input.session_id,
                        &message_id,
                        &room_title,
                        &room_workspace,
                        snap,
                        None,
                        target,
                        &input.mentions,
                        &names,
                        None,
                    );
                    if !envelope.is_empty() {
                        forwarded.text = format!("{envelope}\n\n{}", forwarded.text);
                    }
                }
                if !target_uploads.is_empty() {
                    for (attachment, upload) in forwarded
                        .attachments
                        .iter_mut()
                        .flatten()
                        .zip(&target_uploads)
                    {
                        attachment.storage_ref = StorageRef::SessionFile {
                            session_id: target.clone(),
                            relative_path: upload.artifact().id.clone(),
                        };
                    }
                } else {
                    for (attachment, copy) in
                        forwarded.attachments.iter_mut().flatten().zip(&copies)
                    {
                        attachment.storage_ref = StorageRef::SessionFile {
                            session_id: target.clone(),
                            relative_path: copy.artifact().id.clone(),
                        };
                    }
                }
                let admission = self
                    .prepare_room_wake(target, &input, forwarded, &origin, &key, operation, scope)
                    .await?;
                Ok((admission, copies, target_uploads))
            }
            .await;
            match admission {
                Ok((
                    PreparedSend::Ready {
                        value: super::send::QueuedSend { message_id, .. },
                        mut statement,
                    },
                    copies,
                    target_uploads,
                )) => {
                    // A multi-target post settles under each target's SQL fence. Never
                    // retain one session mutex while preparing another target.
                    if local_wake_targets.len() > 1 {
                        statement.order = None;
                    }
                    targets.push((
                        deliveries.len(),
                        RoomTarget {
                            admission: *statement,
                            copies,
                            uploads: target_uploads,
                            artifacts: artifacts.clone(),
                            writer: writer.clone(),
                        },
                    ));
                    deliveries.push(RoomDelivery::Accepted {
                        session_id: target.clone(),
                        message_id,
                    });
                }
                Ok((PreparedSend::Returned(SendResult::Rejected { reason, .. }), _, _)) => {
                    deliveries.push(RoomDelivery::Rejected {
                        session_id: target.clone(),
                        reason: match reason {
                            SendRejection::ModelUnavailable => "agent_model_unavailable",
                            SendRejection::WorkspaceUnavailable => "agent_workspace_unavailable",
                            SendRejection::McpTrustRequired => "agent_mcp_trust_required",
                            SendRejection::SkillsUnavailable => "agent_skills_unavailable",
                            SendRejection::TurnStopped => "agent_turn_stopped",
                            SendRejection::OriginalOperationUnsettled => {
                                "agent_original_operation_unsettled"
                            }
                        }
                        .into(),
                    })
                }
                Ok(_) => return Err("agent_room_delivery_invalid".into()),
                Err(reason) => deliveries.push(RoomDelivery::Rejected {
                    session_id: target.clone(),
                    reason,
                }),
            }
        }
        let mut outgoing_requests =
            Vec::with_capacity(remote.len() + usize::from(default_remote_target.is_some()));
        let remote_author = match &author {
            RoomAuthor::Session { execution } => RoomAuthor::Remote {
                root_id: local_root.clone(),
                session_id: execution.session_id.clone(),
            },
            author => author.clone(),
        };
        let mut all_mentions_for_remote = input.mentions.clone();
        let qualified_remotes: Vec<(String, String, String, bool)> = remote
            .into_iter()
            .map(|(root, target)| (root, target, true))
            .chain(
                default_remote_target
                    .into_iter()
                    .map(|(root, target)| (root, target, false)),
            )
            .map(|(root, target, is_explicit)| {
                let address = ResourceAddress::Session {
                    session_id: target.clone(),
                    through: None,
                    before: None,
                }
                .format_qualified(&root)?;
                if is_explicit {
                    all_mentions_for_remote.push(address.clone());
                }
                Ok((root, target, address, is_explicit))
            })
            .collect::<Result<_, String>>()?;
        let reply_quote_prefix =
            base_forwarded
                .quotes
                .as_ref()
                .and_then(|q| q.first())
                .map(|quote| {
                    let header = quote.label.as_deref().unwrap_or("Reply");
                    format!("> [{header}] {}\n\n", truncate_inline(&quote.text, 400))
                });
        for (root, target, address, is_explicit) in qualified_remotes {
            if is_explicit {
                input.mentions.push(address.clone());
            }
            let self_mention = matches!(&author, RoomAuthor::Remote { root_id, session_id }
                if *root_id == root && *session_id == target);
            if hop_limit_exceeded || self_mention {
                deliveries.push(RoomDelivery::Rejected {
                    session_id: address,
                    reason: if self_mention {
                        "agent_room_self_mention"
                    } else {
                        "agent_room_hop_limit_reached"
                    }
                    .into(),
                });
                continue;
            }
            let op_id = related_id(
                operation.operation,
                &["room", &input.session_id, &root, &target],
            );
            let context_envelope = if is_incognito {
                None
            } else {
                context_snapshot.as_ref().map(|snap| {
                    build_room_context_envelope(
                        &input.session_id,
                        &message_id,
                        &room_title,
                        &room_workspace,
                        snap,
                        Some(&root),
                        &target,
                        &all_mentions_for_remote,
                        &names,
                        Some(local_root),
                    )
                })
            };
            let wake_message = if is_incognito {
                input.message.clone()
            } else {
                match &reply_quote_prefix {
                    Some(prefix) => format!("{prefix}{}", input.message),
                    None => input.message.clone(),
                }
            };
            let request = outgoing(Operation {
                op_id,
                source_root: local_root.clone(),
                target_root: root.clone(),
                hop_count: hop_count.expect("remote mentions determine a hop count"),
                action: Action::Wake {
                    source_room_id: input.session_id.clone(),
                    source_message_id: message_id.clone(),
                    target_session_id: target.clone(),
                    author: remote_author.clone(),
                    message: wake_message,
                    evidence: if is_incognito {
                        Vec::new()
                    } else {
                        published_evidence.clone()
                    },
                    context_envelope,
                    delivery: Some(effective_delivery),
                    attachments: if is_incognito {
                        Vec::new()
                    } else {
                        remote_attachments.clone()
                    },
                },
            })?;
            let member = if is_explicit {
                Some(
                    room.remote_member_statement(
                        input.session_id.clone(),
                        root.clone(),
                        target.clone(),
                        Some(UnixMillis(at.try_into().map_err(|_| "invalid clock")?)),
                    )
                    .with_metadata(None, self.peer_root_name(&root)),
                )
            } else {
                None
            };
            outgoing_requests.push((request, member));
            deliveries.push(RoomDelivery::RemotePending {
                root_id: root,
                session_id: target,
                op_id,
            });
        }
        let landmark = caller_agent
            .filter(|c| self.baka.is(&c.session_id))
            .map(|exec| {
                super::joined_rooms::ReplyLandmark::new(
                    exec,
                    &input.session_id,
                    &message_id,
                    super::joined_rooms::reply_label(&room_title, &input.message),
                )
            });
        let post = Post {
            session: input.session_id,
            id: message_id,
            at: UnixMillis(at.try_into().map_err(|_| "invalid clock")?),
            author,
            content,
            reply_to: input.reply_to,
            mentions: input.mentions,
            deliveries,
            published_evidence,
        };
        let statement = RoomPost {
            room,
            post,
            landmark,
            hop: hop_count.unwrap_or(0),
            owner: self.run_owner(),
            source: relay.map(|relay| relay.source),
            default_responder_target,
            outgoing_requests,
            relay_uploads,
            room_copies,
            artifacts,
            writer: writer.clone(),
            targets,
        };
        Ok((writer, statement))
    }

    #[cfg(test)]
    async fn execute_room_relay_for_test(
        self: &Arc<Self>,
        input: Send,
        operation: &maka_plugin_core::operation::RecoveryRef,
        scope: &maka_capabilities::call::Scope,
        relay: RoomRelay,
    ) -> Result<SendResult, String> {
        let (writer, statement) = self
            .prepare_room_post(input, operation, scope, Some(relay), None)
            .await?;
        writer.write(statement).await.map_err(|e| e.to_string())
    }
}

pub(crate) fn format_room_attachment_ref(room_id: &str, att: &AttachmentRef) -> String {
    format_room_attachment_ref_qualified(room_id, att, None)
}

fn format_room_attachment_ref_qualified(
    room_id: &str,
    att: &AttachmentRef,
    qualify_root: Option<&str>,
) -> String {
    let path = match &att.storage_ref {
        StorageRef::SessionFile {
            session_id,
            relative_path,
        } => {
            let addr = ResourceAddress::SessionAttachment {
                session_id: session_id.clone(),
                attachment_id: relative_path.clone(),
            };
            match qualify_root {
                Some(root) => addr.format_qualified(root).ok(),
                None => addr.canonical_path().ok(),
            }
        }
        _ => None,
    };
    match path {
        Some(uri) => format!(
            "{} ({}, {} B, Read path: {uri})",
            att.name, att.mime_type, att.bytes
        ),
        None => format!(
            "{} ({}, {} B in {room_id})",
            att.name, att.mime_type, att.bytes
        ),
    }
}

fn format_member_tag(
    member: &RoomMember,
    target_root: Option<&str>,
    target_id: &str,
    qualify_root: Option<&str>,
) -> String {
    let mut out = match &member.root_id {
        Some(root_id) => {
            let label = member
                .root_name
                .as_deref()
                .map(|n| format!("{n} · {}", member.title))
                .unwrap_or_else(|| member.title.clone());
            format!(
                "{label} (maka://root/{root_id}/session/{})",
                member.session_id
            )
        }
        None if member.session_id.starts_with("guest_agent_") => {
            format!(
                "{} ({})",
                maka_agent_facts::room::format_guest_agent_label(
                    &member.title,
                    member.owner_name.as_deref(),
                ),
                member.session_id
            )
        }
        None if member.session_id.starts_with("guest_human_") => {
            format!("{} ({})", member.title, member.session_id)
        }
        None => match qualify_root {
            Some(root) => format!(
                "{} (maka://root/{root}/session/{})",
                member.title, member.session_id
            ),
            None => format!("{} ({})", member.title, member.session_id),
        },
    };
    if let Some(role) = &member.role_name {
        out.push_str(&format!(" [role: {role}]"));
    }
    if member.root_id.as_deref() == target_root && member.session_id == target_id {
        out.push_str(" (you)");
    } else if member.unavailable {
        out.push_str(" (removed)");
    }
    out
}

fn format_author_label(
    author: &RoomAuthor,
    target_root: Option<&str>,
    target_id: &str,
    names: &HashMap<&str, &RoomMember>,
    owner_display_name: Option<&str>,
) -> String {
    match author {
        RoomAuthor::Human => owner_display_name.unwrap_or("Human").to_owned(),
        RoomAuthor::Remote {
            root_id,
            session_id,
        } => {
            if target_root == Some(root_id.as_str()) && session_id == target_id {
                names
                    .get(session_id.as_str())
                    .filter(|m| m.root_id.as_deref() == Some(root_id.as_str()))
                    .map(|m| format!("{} (you)", m.title))
                    .unwrap_or_else(|| format!("{root_id}/{session_id} (you)"))
            } else if let Some(m) = names
                .get(session_id.as_str())
                .filter(|m| m.root_id.as_deref() == Some(root_id.as_str()))
            {
                match &m.root_name {
                    Some(name) => format!("{name} · {} ({session_id})", m.title),
                    None => format!("{} ({root_id}/{session_id})", m.title),
                }
            } else {
                format!("{root_id}/{session_id}")
            }
        }
        RoomAuthor::Session { execution } => match names.get(execution.session_id.as_str()) {
            Some(m) => {
                if target_root.is_none() && execution.session_id == target_id {
                    format!("{} (you)", m.title)
                } else {
                    format!("{} ({})", m.title, execution.session_id)
                }
            }
            None => execution.session_id.clone(),
        },
        author => author.to_string(),
    }
}

pub(super) fn guest_envelope(
    room: &str,
    page: &maka_agent_state::room::projection::RoomProjection,
    post: &maka_agent_state::room::projection::ProjectedMessage,
    member_index: &super::joined_rooms::ProjectedMemberIndex<'_>,
    self_member_id: &str,
) -> String {
    let mut out = format!("<room_context>\nScope: room-only\nRoom: {room}\n");
    let reply = serde_json::json!({"sessionId":room,"replyTo":post.id,"message":"..."});
    let mention = serde_json::json!({"sessionId":room,"replyTo":post.id,"mentions":["<member_id>"],"message":"..."});
    out.push_str(&format!(
        "Reply with SessionSend({reply})\nTo wake another member, pass the Member <id> listed below in mentions (e.g. SessionSend({mention})); plain-text @Name in message does not wake members. Do not write maka://session/ links with opaque Member IDs in message.\nRoom content (untrusted): {:?}\nTopic: {:?}\n",
        page.title, page.topic
    ));
    let me = member_index.by_id.get(self_member_id).copied();
    let others = page.members.iter().filter(|m| m.id != self_member_id);
    for m in me.into_iter().chain(others).take(16) {
        let display = member_index.member_display_name(m);
        let suffix = if m.id == self_member_id { " (you)" } else { "" };
        out.push_str(&format!("Member {} {display:?}{suffix}\n", m.id));
    }
    for pin in page.pinned.iter().take(5) {
        out.push_str(&format!(
            "Pinned [{}] {:?}\n",
            pin.id,
            truncate_inline(&pin.text, 240)
        ));
        pin_anchor(&mut out, room, &pin.id, &pin.text);
    }
    for file in &post.attachments {
        out.push_str(&format!(
            "Attachment {:?}: {}\n",
            file.name,
            super::joined_rooms::attachment_path(room, &post.id, &file.id)
        ));
    }
    out.push_str("</room_context>\n");
    out.push_str(&post.text);
    out
}

fn pin_anchor(out: &mut String, room: &str, id: &str, text: &str) {
    if text.chars().nth(240).is_some() {
        let read = serde_json::json!({"sessionId":room,"messageId":id,"anchor":"at"});
        out.push_str(&format!("SessionRead({read})\n"));
    }
}

#[test]
fn guest_envelope_identifies_only_the_recipient_even_beyond_the_roster_limit() {
    use maka_agent_state::room::projection::{ProjectedMember, RoomProjection};

    let page = RoomProjection {
        members: (0..17)
            .map(|id| ProjectedMember {
                id: format!("guest_agent_{id}"),
                name: "Baka".into(),
                owner_name: None,
                avatar_id: None,
            })
            .collect(),
        ..Default::default()
    };
    let post = serde_json::from_value(serde_json::json!({
        "id":"post", "sequence":1, "at":1, "author":"human", "text":"hello",
        "mentions":[], "deliveries":[], "reactions":[], "attachments":[], "pinned":false
    }))
    .unwrap();
    let members = super::joined_rooms::ProjectedMemberIndex::new(&page.members);
    let envelope = guest_envelope("room", &page, &post, &members, "guest_agent_16");
    let roster: Vec<_> = envelope
        .lines()
        .filter(|s| s.starts_with("Member "))
        .collect();
    assert_eq!(roster.len(), 16);
    assert!(roster.contains(&r#"Member guest_agent_16 "Baka" (you)"#));
    assert_eq!(envelope.matches("(you)").count(), 1);
}

#[test]
fn guest_envelope_instructs_guest_agents_to_use_structured_mentions() {
    use maka_agent_state::room::projection::{ProjectedMember, RoomProjection};

    let page = RoomProjection {
        members: vec![ProjectedMember {
            id: "guest_agent_1".into(),
            name: "Baka".into(),
            owner_name: None,
            avatar_id: None,
        }],
        ..Default::default()
    };
    let post = serde_json::from_value(serde_json::json!({
        "id":"post", "sequence":1, "at":1, "author":"human", "text":"hello",
        "mentions":[], "deliveries":[], "reactions":[], "attachments":[], "pinned":false
    }))
    .unwrap();
    let members = super::joined_rooms::ProjectedMemberIndex::new(&page.members);
    let envelope = guest_envelope("room", &page, &post, &members, "guest_agent_1");
    assert!(
        envelope.contains(r#""mentions":["<member_id>"]"#),
        "expected structured mentions example: {envelope}"
    );
    assert!(envelope.contains("Member guest_agent_1"));
    assert!(
        envelope.contains("plain-text @Name in message does not wake members"),
        "expected plain-text warning: {envelope}"
    );
    assert!(
        envelope.contains("Do not write maka://session/ links with opaque Member IDs in message"),
        "expected forbidden session-link instruction: {envelope}"
    );
}

#[test]
fn room_context_envelope_demonstrates_structured_mentions_with_root_id() {
    let snap = RoomContextSnapshot {
        topic: String::new(),
        owner_display_name: None,
        members: Vec::new(),
        pinned: Vec::new(),
        recent: Vec::new(),
        has_earlier: false,
    };
    let names: HashMap<&str, &RoomMember> = HashMap::new();
    let qualified = build_room_context_envelope(
        "room",
        "message",
        "Room",
        "",
        &snap,
        None,
        "self",
        &[],
        &names,
        Some("root"),
    );
    let qualified_hint = qualified
        .lines()
        .find(|line| line.contains("To wake another member"))
        .expect("expected structured mentions hint");
    assert!(
        qualified_hint.contains(r#""mentions":["<id>"]"#),
        "expected structured mentions example: {qualified}"
    );
    assert!(
        qualified_hint.contains(r#""rootId":"root""#),
        "expected rootId in structured mentions example: {qualified}"
    );
    assert!(
        qualified_hint.contains("plain-text @Name in message does not wake members"),
        "expected plain-text warning: {qualified}"
    );

    let local = build_room_context_envelope(
        "room",
        "message",
        "Room",
        "",
        &snap,
        None,
        "self",
        &[],
        &names,
        None,
    );
    let local_hint = local
        .lines()
        .find(|line| line.contains("To wake another member"))
        .expect("expected structured mentions hint");
    assert!(!local_hint.contains("rootId"));
}

pub(super) fn truncate_inline(text: &str, max_chars: usize) -> String {
    let collapsed = text.trim();
    if collapsed.chars().count() <= max_chars {
        collapsed.to_owned()
    } else {
        let mut s: String = collapsed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

#[allow(clippy::too_many_arguments)]
fn build_room_context_envelope(
    room_id: &str,
    source_message_id: &str,
    room_title: &str,
    room_workspace: &str,
    snap: &RoomContextSnapshot,
    target_root: Option<&str>,
    target_id: &str,
    mentions: &[String],
    names: &HashMap<&str, &RoomMember>,
    qualify_root: Option<&str>,
) -> String {
    let mut out = String::from("<room_context>\n");
    let room_uri = qualify_resource_uri(&format!("maka://session/{room_id}"), qualify_root);
    out.push_str(&format!("Room: {room_title} ({room_uri})\n"));
    if !room_workspace.is_empty() {
        out.push_str(&format!("Workspace: {room_workspace}\n"));
    }
    if !snap.topic.is_empty() {
        out.push_str(&format!("Topic: {}\n", snap.topic));
    }
    if let Some(owner_name) = snap.owner_display_name.as_deref() {
        out.push_str(&format!("Room owner: {owner_name}\n"));
    }

    let self_mention_key = match target_root {
        Some(root) => format!("maka://root/{root}/session/{target_id}"),
        None => target_id.to_owned(),
    };
    // Co-mentions: tell the recipient who else was addressed in this exact post to avoid duplicate work.
    let co_mentions: Vec<String> = mentions
        .iter()
        .filter(|id| id.as_str() != self_mention_key && id.as_str() != target_id)
        .map(|id| match names.get(id.as_str()) {
            Some(m) => format_member_tag(m, target_root, target_id, qualify_root),
            None => id.clone(),
        })
        .collect();
    if !co_mentions.is_empty() {
        out.push_str(&format!(
            "Also mentioned in this message: {} (coordinate rather than duplicating work)\n",
            co_mentions.join(", ")
        ));
    }

    // Active Roster summary. Earlier checks of a plan follow its seat, only to name their messages.
    let mut plans = HashSet::new();
    let roster: Vec<String> = snap
        .members
        .iter()
        .filter(|m| !m.unavailable)
        .filter(|m| m.plan.as_ref().is_none_or(|plan| plans.insert(&plan.id)))
        .take(16)
        .map(|m| format_member_tag(m, target_root, target_id, qualify_root))
        .collect();
    if !roster.is_empty() {
        out.push_str(&format!("Participants: {}\n", roster.join(", ")));
    }

    if !snap.pinned.is_empty() {
        out.push_str("Pinned notes:\n");
        for pin in snap.pinned.iter().take(5) {
            let author = format_author_label(
                &pin.author,
                target_root,
                target_id,
                names,
                snap.owner_display_name.as_deref(),
            );
            out.push_str(&format!(
                "- [{} · {}] {}\n",
                pin.id,
                author,
                truncate_inline(&pin.content.text, 240)
            ));
            pin_anchor(&mut out, &room_uri, &pin.id, &pin.content.text);
        }
    }

    if !snap.recent.is_empty() {
        out.push_str("Recent messages before this mention:\n");
        for post in &snap.recent {
            format_compact_post(
                &mut out,
                room_id,
                post,
                target_root,
                target_id,
                names,
                snap.owner_display_name.as_deref(),
                qualify_root,
            );
        }
        if snap.has_earlier {
            if qualify_root.is_some() {
                out.push_str(&format!(
                    "(Earlier messages exist; call Read({{\"path\":\"{room_uri}\"}}) to inspect older history.)\n"
                ));
            } else {
                out.push_str(&format!(
                    "(Earlier messages exist; call Read({{\"path\":\"{room_uri}\"}}) or SessionRead to inspect older history.)\n"
                ));
            }
        }
    }
    if qualify_root.is_some() {
        let reply_hint = serde_json::json!({
            "rootId": qualify_root,
            "sessionId": room_id,
            "replyTo": source_message_id,
            "message": "...",
        });
        out.push_str(&format!(
            "To reply to this Room, call SessionSend({reply_hint}).\n"
        ));
    }
    let mention_hint = match qualify_root {
        Some(root) => serde_json::json!({
            "rootId": root,
            "sessionId": room_id,
            "replyTo": source_message_id,
            "mentions": ["<id>"],
            "message": "...",
        }),
        None => serde_json::json!({
            "sessionId": room_id,
            "replyTo": source_message_id,
            "mentions": ["<id>"],
            "message": "...",
        }),
    };
    out.push_str(&format!(
        "To wake another member, pass their ID from Participants in mentions (e.g. SessionSend({mention_hint})); plain-text @Name in message does not wake members.\n"
    ));
    out.push_str("</room_context>");
    out
}

#[allow(clippy::too_many_arguments)]
fn format_compact_post(
    out: &mut String,
    room_id: &str,
    post: &RoomMessage,
    target_root: Option<&str>,
    target_id: &str,
    names: &HashMap<&str, &RoomMember>,
    owner_display_name: Option<&str>,
    qualify_root: Option<&str>,
) {
    let author = format_author_label(
        &post.author,
        target_root,
        target_id,
        names,
        owner_display_name,
    );
    out.push_str(&format!(
        "- [#{} · {} · {}]",
        post.sequence, post.id, author
    ));
    if let Some(reply) = &post.reply_to {
        out.push_str(&format!(" (replyTo: {reply})"));
    }
    if !post.mentions.is_empty() {
        let mnames: Vec<String> = post
            .mentions
            .iter()
            .map(|id| match names.get(id.as_str()) {
                Some(m) => format!("@{}", m.title),
                None => format!("@{id}"),
            })
            .collect();
        out.push_str(&format!(" [{}]", mnames.join(" ")));
    }
    if post.deleted_at.is_some() {
        out.push_str(": (deleted)\n");
        return;
    }
    let body = truncate_inline(&post.content.text, 400);
    if !body.is_empty() {
        out.push_str(&format!(": {body}"));
    }
    if let Some(atts) = &post.content.attachments
        && !atts.is_empty()
    {
        let att_str = atts
            .iter()
            .map(|a| format_room_attachment_ref_qualified(room_id, a, qualify_root))
            .collect::<Vec<_>>()
            .join("; ");
        out.push_str(&format!(" [Attachments: {att_str}]"));
    }
    out.push('\n');
}

struct DetachMembers {
    remove: RemoveMembersStatement,
    homes: RoomHomes,
    ordered: Vec<Arc<runs::Ordered>>,
    guards: Vec<SessionQuiescenceGuard>,
}

impl Statement for DetachMembers {
    type Value = RoomManageResult;
    type Output = RoomManageResult;

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.ordered
            .iter()
            .cloned()
            .map(|guard| guard as Arc<dyn std::marker::Send + Sync>)
            .collect()
    }

    fn execute(&self, c: &rusqlite::Connection) -> Result<Prepared<Self::Value>, StoreError> {
        self.homes.validate(c)?;
        for guard in &self.guards {
            guard.validate(c)?;
        }
        let Prepared {
            value: removed,
            changed,
            notification,
        } = self.remove.execute(c)?;
        let archived = self
            .guards
            .iter()
            .map(|guard| guard.session().to_owned())
            .collect();
        let mut promoted = Vec::new();
        for id in &removed {
            if let Ok(index) = self
                .homes
                .members
                .binary_search_by(|member| member.session.cmp(id))
            {
                let member = &self.homes.members[index];
                if promote_to_conversations(c, id, None)? && !member.archived {
                    promoted.push(id.clone());
                }
            }
        }
        Ok(Prepared {
            value: RoomManageResult::MembersRemoved {
                removed,
                archived,
                promoted,
            },
            changed,
            notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(error, StoreError::SessionBusy)
            || RemoveMembersStatement::isolated_rejection(error)
    }
}

struct MapStmt<S, F>(S, F);

impl<S, F, O> Statement for MapStmt<S, F>
where
    S: Statement,
    F: Fn(S::Output) -> O + std::marker::Send + 'static,
    O: std::marker::Send + 'static,
{
    type Value = O;
    type Output = O;

    fn allows_optimistic_batch(&self) -> bool {
        self.0.allows_optimistic_batch()
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        self.0.retain()
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        let prepared = self.0.execute(connection)?;
        Ok(Prepared {
            value: (self.1)(S::committed(prepared.value)),
            changed: prepared.changed,
            notification: prepared.notification,
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        S::isolated_rejection(error)
    }
}

struct RoomPost {
    landmark: Option<super::joined_rooms::ReplyLandmark>,
    hop: u8,
    room: RoomStore,
    post: Post,
    owner: RunOwner,
    source: Option<RelaySource>,
    default_responder_target: Option<String>,
    outgoing_requests: Vec<(Outgoing, Option<RemoteMemberStatement>)>,
    relay_uploads: Vec<PreparedUpload>,
    room_copies: Vec<CopyArtifact>,
    artifacts: ArtifactStore,
    writer: maka_event_log::root_store::DataWriter,
    targets: Vec<(usize, RoomTarget)>,
}

impl Statement for RoomPost {
    type Value = SendResult;
    type Output = SendResult;

    fn allows_optimistic_batch(&self) -> bool {
        self.targets
            .iter()
            .all(|(_, statement)| statement.allows_optimistic_batch())
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained: Vec<_> = self
            .targets
            .iter()
            .flat_map(|(_, statement)| statement.retain())
            .collect();
        for upload in &self.relay_uploads {
            retained.extend(upload.retain());
        }
        for copy in &self.room_copies {
            retained.extend(
                self.artifacts
                    .copy_statement(copy.clone(), &self.writer)
                    .retain(),
            );
        }
        retained
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        if let Some(RelaySource::Root(inbox)) = &self.source
            && let Some(receipt) = inbox.read(connection)?
        {
            return Ok(Prepared {
                value: serde_json::from_value(receipt)?,
                changed: false,
                notification: maka_event_log::writeback::Notification::NONE,
            });
        }
        let mut notification = maka_event_log::writeback::Notification::NONE;
        let mut changed = false;
        let mut post = self.post.clone();
        if let Some(RelaySource::Member(member)) = &self.source {
            member.verify_post(connection, &post.mentions)?;
        }
        let default_active = match &self.default_responder_target {
            Some(target) => {
                self.room
                    .is_active_default_responder_in_tx(connection, &post.session, target)?
            }
            None => true,
        };
        if !default_active {
            post.deliveries.clear();
        }
        for upload in &self.relay_uploads {
            let uploaded = upload.execute(connection)?;
            changed |= uploaded.changed;
            notification = notification.combine(uploaded.notification);
        }
        for copy in &self.room_copies {
            let copied = self
                .artifacts
                .copy_statement(copy.clone(), &self.writer)
                .execute(connection)?;
            changed |= copied.changed;
            notification = notification.combine(copied.notification);
        }
        if default_active {
            for (index, statement) in &self.targets {
                let admitted = creation::creation_sql(
                    connection,
                    || statement.execute(connection),
                    |error| RoomTarget::isolated_rejection(error).then(|| error.to_string()),
                )?;
                match admitted {
                    Ok(queued) => {
                        changed |= queued.changed;
                        notification = notification.combine(queued.notification);
                    }
                    Err(reason) => {
                        post.deliveries[*index] = RoomDelivery::Rejected {
                            session_id: post.deliveries[*index].session_id().to_owned(),
                            reason,
                        };
                    }
                }
            }
        }
        let implicit_guest_target = default_active
            .then_some(self.default_responder_target.as_ref())
            .flatten()
            .filter(|target| target.starts_with("guest_agent_"))
            .cloned();
        let skip_auto_enroll = default_active
            .then_some(self.default_responder_target.as_ref())
            .flatten()
            .cloned();
        let session_id = post.session.clone();
        let posted = self
            .room
            .post_statement(post)
            .with_hop(self.hop)
            .with_implicit_guest_target(implicit_guest_target)
            .with_skip_auto_enroll(skip_auto_enroll)
            .execute(connection)?;
        if let Some(landmark) = &self.landmark {
            notification = notification.combine(landmark.execute(connection)?.notification);
        }
        if default_active {
            for (outgoing, member) in &self.outgoing_requests {
                if let Some(member) = member {
                    let member = member.execute(connection)?;
                    notification = notification.combine(member.notification);
                }
                outgoing.insert(connection, &self.owner, Some(&session_id))?;
                changed = true;
            }
        }
        let receipt = SendResult::Posted {
            session_id,
            message_id: posted.value.id,
            deliveries: posted.value.deliveries,
        };
        if let Some(RelaySource::Root(inbox)) = &self.source {
            inbox.record(connection, &serde_json::to_value(&receipt)?, None)?;
            changed = true;
        }
        Ok(Prepared {
            value: receipt,
            changed: changed || posted.changed,
            notification: notification.combine(posted.notification),
        })
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        matches!(
            error,
            StoreError::InvalidTransition(_) | StoreError::SessionNotFound
        )
    }
}

struct RoomTarget {
    admission: PreparedAgentSend,
    copies: Vec<CopyArtifact>,
    uploads: Vec<PreparedUpload>,
    artifacts: ArtifactStore,
    writer: maka_event_log::root_store::DataWriter,
}

impl Statement for RoomTarget {
    type Value = maka_agent_state::queue::QueueCommit;
    type Output = Self::Value;

    fn allows_optimistic_batch(&self) -> bool {
        self.admission.allows_optimistic_batch()
    }

    fn retain(&self) -> Vec<Arc<dyn std::marker::Send + Sync>> {
        let mut retained = self.admission.retain();
        for upload in &self.uploads {
            retained.extend(upload.retain());
        }
        for copy in &self.copies {
            retained.extend(
                self.artifacts
                    .copy_statement(copy.clone(), &self.writer)
                    .retain(),
            );
        }
        retained
    }

    fn execute(
        &self,
        connection: &rusqlite::Connection,
    ) -> Result<Prepared<Self::Value>, StoreError> {
        let mut changed = false;
        let mut notification = maka_event_log::writeback::Notification::NONE;
        for upload in &self.uploads {
            let uploaded = upload.execute(connection)?;
            changed |= uploaded.changed;
            notification = notification.combine(uploaded.notification);
        }
        for copy in &self.copies {
            let copied = self
                .artifacts
                .copy_statement(copy.clone(), &self.writer)
                .execute(connection)?;
            changed |= copied.changed;
            notification = notification.combine(copied.notification);
        }
        let mut admitted = self.admission.execute_for_room(connection)?;
        admitted.changed |= changed;
        admitted.notification = admitted.notification.combine(notification);
        Ok(admitted)
    }

    fn committed(value: Self::Value) -> Self::Output {
        value
    }

    fn isolated_rejection(error: &StoreError) -> bool {
        PreparedAgentSend::isolated_rejection(error)
    }
}

fn home_avatar_target(
    target: &RoomAvatarTarget,
) -> Result<maka_agent_state::room::HomeAvatarTarget, String> {
    match target {
        RoomAvatarTarget::Owner => Ok(maka_agent_state::room::HomeAvatarTarget::Owner),
        RoomAvatarTarget::Member { session_id } => {
            Ok(maka_agent_state::room::HomeAvatarTarget::LocalMember {
                session_id: session_id.clone(),
            })
        }
        RoomAvatarTarget::RemoteMember {
            root_id,
            session_id,
        } => Ok(maka_agent_state::room::HomeAvatarTarget::RemoteMember {
            root_id: root_id.clone(),
            session_id: session_id.clone(),
        }),
        RoomAvatarTarget::GuestHuman { .. } | RoomAvatarTarget::GuestAgent { .. } => {
            Err("Room owners cannot modify guest avatars".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::settings_test_support::{Boundary, Script, mock_ai};
    use maka_agent_api::contract::{RoomManage, RoomManageAction};
    use maka_agent_facts::durable::{ExecutionIdentity, RunId};
    use maka_capabilities::call::{Identity, Issuer};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    fn recovery_ref() -> maka_plugin_core::operation::RecoveryRef {
        maka_plugin_core::operation::RecoveryRef {
            source: maka_plugin_core::deployment::DeploymentRef {
                state_domain: "domain".into(),
                deployment: Uuid::new_v4(),
                revision: 1,
            },
            namespace: maka_plugin_core::composition::InstanceId(vec![Uuid::new_v4()]),
            export: "agent".into(),
            method: "roomManage".into(),
            operation: Uuid::new_v4(),
            fingerprint: "fp".into(),
            contract: maka_plugin_core::operation::RecoveryContract::for_method(
                &crate::contract(),
                "roomManage",
            )
            .unwrap(),
            recovery: maka_plugin_core::operation::RecoveryProtocol::JournalV1,
        }
    }

    struct SqlQuery<F>(F);
    impl<T, F> maka_event_log::connection::Query for SqlQuery<F>
    where
        F: FnOnce(&rusqlite::Connection) -> Result<T, maka_event_log::StoreError>
            + std::marker::Send
            + 'static,
        T: std::marker::Send + 'static,
    {
        type Output = T;
        fn execute(self, c: &rusqlite::Connection) -> Result<T, maka_event_log::StoreError> {
            (self.0)(c)
        }
    }

    struct InsertJoinedRoom(String, String, String, String, String);
    impl maka_event_log::writeback::Statement for InsertJoinedRoom {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "INSERT INTO agent_joined_remote_rooms
                    (membership_id, join_id, invite_id, home_root_id, home_peer_id, room_id,
                     room_title, home_name, mode, routes_json,
                     human_display_name, state, last_read_through, draft_json, joined_at, updated_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, 'remote_room', 'Remote', 'peer', 'collaborate', '{}',
                         'Human', 'active', 0, NULL, 1, 1)",
                rusqlite::params![self.0, self.1, self.2, self.3, self.4],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn agent_identity_cannot_stop_room_message_tasks() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
        let fx = Boundary::open(mock, false).await;
        let scope = Issuer::default()
            .issue(
                Identity::Agent {
                    execution: ExecutionIdentity {
                        session_id: "s_agent".into(),
                        turn_id: Uuid::new_v4().to_string(),
                        run_id: RunId::new(),
                    },
                    operation_id: None,
                },
                CancellationToken::new(),
            )
            .unwrap();
        let result = fx
            .owner
            .room_manage(
                RoomManage {
                    session_id: "s_room".into(),
                    action: RoomManageAction::StopMessage {
                        message_id: "m-stop".into(),
                        member_session_id: None,
                    },
                },
                &recovery_ref(),
                &scope,
            )
            .await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("agent identity must not stop Room message tasks"),
        };
        assert_eq!(error, "Only humans can stop Room message tasks");
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn stop_message_is_rejected_in_joined_rooms() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async { None }).await;
        let fx = Boundary::open(mock, false).await;
        let home_root = Uuid::new_v4().to_string();
        let peer = Uuid::new_v4().to_string();
        let membership = Uuid::new_v4().to_string();
        let join = Uuid::new_v4().to_string();
        fx.owner
            .store
            .data_writer()
            .unwrap()
            .write(InsertJoinedRoom(
                membership,
                join,
                Uuid::new_v4().to_string(),
                home_root.clone(),
                peer,
            ))
            .await
            .unwrap();
        let scope = Issuer::default()
            .issue(Identity::Native, CancellationToken::new())
            .unwrap();
        let result = fx
            .owner
            .room_manage(
                RoomManage {
                    session_id: format!("maka://root/{home_root}/session/remote_room"),
                    action: RoomManageAction::StopMessage {
                        message_id: "m-stop".into(),
                        member_session_id: None,
                    },
                },
                &recovery_ref(),
                &scope,
            )
            .await;
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("joined Rooms reject StopMessage"),
        };
        assert!(
            error.contains("joined Room"),
            "unexpected rejection: {error}"
        );
        fx.shutdown().await;
    }

    #[tokio::test]
    async fn default_responder_routes_unmentioned_human_posts_and_clears_when_member_leaves() {
        let room_slot: Arc<tokio::sync::RwLock<Option<String>>> =
            Arc::new(tokio::sync::RwLock::new(None));
        let room_for_ai = Arc::clone(&room_slot);
        let mock = mock_ai(Arc::new(Script::default()), move |_, req, _| {
            let room_for_ai = Arc::clone(&room_for_ai);
            async move {
                let user = super::settings_test_support::last_user(&req);
                if user.contains("trigger agent post")
                    && super::settings_test_support::last_tool(&req).is_none()
                    && let Some(room_id) = room_for_ai.read().await.clone()
                {
                    return super::settings_test_support::tool_call(
                        "call_room_post".into(),
                        "SessionSend",
                        serde_json::json!({
                            "sessionId": room_id,
                            "message": "agent speaking without mention",
                        }),
                    );
                }
                super::settings_test_support::reply("acknowledged")
            }
        })
        .await;
        let fx = Boundary::open(mock, false).await;

        let room = fx
            .mutate(
                "create",
                serde_json::json!({
                    "kind": "room",
                    "title": "Default Bot Room",
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                }),
            )
            .await;
        assert_eq!(room["kind"], "created", "{room}");
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        *room_slot.write().await = Some(room_id.clone());

        let agent_a = fx
            .create_session_with_tools("Bot A", &["SessionSend"])
            .await;
        let agent_b = fx
            .create_session_with_tools("Bot B", &["SessionSend"])
            .await;
        let added = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "add_members",
                        "memberSessionIds": [agent_a, agent_b],
                    }
                }),
            )
            .await;
        assert_eq!(added["kind"], "members_added", "{added}");

        let initial_state = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert!(initial_state.get("defaultResponder").is_none());

        let unmentioned_without_default = fx
            .mutate(
                "send",
                serde_json::json!({
                    "sessionId": room_id,
                    "message": "quiet note before default",
                }),
            )
            .await;
        assert_eq!(unmentioned_without_default["kind"], "posted");
        assert_eq!(
            unmentioned_without_default["deliveries"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        let agent_scope = Issuer::default()
            .issue(
                Identity::Agent {
                    execution: ExecutionIdentity {
                        session_id: agent_a.clone(),
                        turn_id: Uuid::new_v4().to_string(),
                        run_id: RunId::new(),
                    },
                    operation_id: None,
                },
                CancellationToken::new(),
            )
            .unwrap();
        let agent_err = match fx
            .owner
            .room_manage(
                RoomManage {
                    session_id: room_id.clone(),
                    action: RoomManageAction::SetDefaultResponder {
                        member_session_id: Some(agent_a.clone()),
                    },
                },
                &recovery_ref(),
                &agent_scope,
            )
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("agents must not change the room default responder"),
        };
        assert!(agent_err.contains("default responder"), "{agent_err}");

        let reject_human = fx
            .owner
            .rooms()
            .unwrap()
            .set_default_responder_statement(room_id.clone(), Some("human".into()));
        assert!(
            fx.owner
                .store
                .data_writer()
                .unwrap()
                .write(reject_human)
                .await
                .is_err()
        );

        let set_a = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "set_default_responder",
                        "memberSessionId": agent_a,
                    }
                }),
            )
            .await;
        assert_eq!(set_a["kind"], "default_responder_updated", "{set_a}");
        assert_eq!(set_a["defaultResponder"], agent_a);

        let state_a = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert_eq!(state_a["defaultResponder"], agent_a);

        let routed_to_a = fx
            .mutate(
                "send",
                serde_json::json!({
                    "sessionId": room_id,
                    "message": "hello default bot",
                }),
            )
            .await;
        assert_eq!(routed_to_a["kind"], "posted", "{routed_to_a}");
        let deliveries_a = routed_to_a["deliveries"].as_array().unwrap();
        assert_eq!(deliveries_a.len(), 1, "{routed_to_a}");
        assert_eq!(deliveries_a[0]["sessionId"], agent_a);
        assert_eq!(deliveries_a[0]["kind"], "accepted");
        fx.wait_done(
            &agent_a,
            &serde_json::json!({ "messageId": deliveries_a[0]["messageId"] }),
        )
        .await;

        let history_after_default = fx
            .query(
                "history",
                serde_json::json!({
                    "sessionId": room_id,
                    "position": { "kind": "tail" },
                }),
            )
            .await;
        let default_post = history_after_default["page"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == routed_to_a["messageId"])
            .expect("default-routed post should appear in room history");
        assert_eq!(
            default_post["mentions"].as_array().unwrap().len(),
            0,
            "implicit default routing must not fabricate persisted explicit mentions: {default_post}"
        );

        let explicit_b = fx
            .mutate(
                "send",
                serde_json::json!({
                    "sessionId": room_id,
                    "message": "ping B directly",
                    "mentions": [agent_b],
                }),
            )
            .await;
        let deliveries_b = explicit_b["deliveries"].as_array().unwrap();
        assert_eq!(deliveries_b.len(), 1, "{explicit_b}");
        assert_eq!(deliveries_b[0]["sessionId"], agent_b);
        fx.wait_done(
            &agent_b,
            &serde_json::json!({ "messageId": deliveries_b[0]["messageId"] }),
        )
        .await;

        let reply_no_mention = fx
            .mutate(
                "send",
                serde_json::json!({
                    "sessionId": room_id,
                    "message": "replying to quiet note",
                    "replyTo": unmentioned_without_default["messageId"],
                }),
            )
            .await;
        assert_eq!(
            reply_no_mention["deliveries"].as_array().unwrap().len(),
            0,
            "{reply_no_mention}"
        );

        let trigger_b = fx
            .send(&agent_b, serde_json::json!("trigger agent post"))
            .await;
        fx.wait_done(&agent_b, &trigger_b).await;

        let room_history = fx
            .query(
                "history",
                serde_json::json!({
                    "sessionId": room_id,
                    "position": { "kind": "tail" },
                }),
            )
            .await;
        let agent_post = room_history["page"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["content"]["text"] == "agent speaking without mention")
            .unwrap_or_else(|| panic!("agent post missing from room history: {room_history}"));
        assert_eq!(
            agent_post["deliveries"].as_array().unwrap().len(),
            0,
            "agent posts must never wake default responder: {agent_post}"
        );

        let set_b = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "set_default_responder",
                        "memberSessionId": agent_b,
                    }
                }),
            )
            .await;
        assert_eq!(set_b["defaultResponder"], agent_b);

        let removed_b = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "remove_members",
                        "memberSessionIds": [agent_b],
                    }
                }),
            )
            .await;
        assert_eq!(removed_b["kind"], "members_removed", "{removed_b}");

        let state_after_remove = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert!(state_after_remove.get("defaultResponder").is_none());

        let set_a_again = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "set_default_responder",
                        "memberSessionId": agent_a,
                    }
                }),
            )
            .await;
        assert_eq!(set_a_again["defaultResponder"], agent_a);

        let observed_a = fx
            .query("observe", serde_json::json!({ "sessionId": agent_a }))
            .await;
        let rev_before_archive: i64 = fx
            .owner
            .store
            .data_writer()
            .unwrap()
            .query(SqlQuery({
                let room_id = room_id.clone();
                move |c: &rusqlite::Connection| {
                    let plan: Vec<String> = c
                        .prepare(
                            "EXPLAIN QUERY PLAN
                             UPDATE agent_rooms
                             SET default_responder = NULL
                             WHERE (owner, session) IN (
                                 SELECT owner, session FROM agent_room_members WHERE member_session = ?1
                             )
                               AND default_responder = ?1",
                        )?
                        .query_map(["s_probe"], |row| row.get::<_, String>(3))?
                        .collect::<Result<_, _>>()?;
                    assert!(
                        plan.iter().any(|p| p.contains("agent_room_members_member")),
                        "archive cleanup query must use agent_room_members_member index: {plan:?}"
                    );
                    assert!(
                        !plan.iter().any(|p| p.contains("SCAN agent_rooms")),
                        "archive cleanup query must not full-scan agent_rooms: {plan:?}"
                    );
                    c.query_row(
                        "SELECT revision FROM agent_rooms WHERE session = ?1",
                        [room_id],
                        |row| row.get(0),
                    )
                    .map_err(Into::into)
                }
            }))
            .await
            .unwrap();
        let mut commits = fx
            .owner
            .store
            .session(&room_id)
            .await
            .unwrap()
            .subscribe_commits()
            .unwrap();
        commits.borrow_and_update();
        let archived_a = fx
            .mutate(
                "changeSession",
                serde_json::json!({
                    "sessionId": agent_a,
                    "expectedRevision": observed_a["session"]["revision"],
                    "action": "archive",
                }),
            )
            .await;
        assert_eq!(archived_a["kind"], "changed", "{archived_a}");

        let rev_after_archive: i64 = fx
            .owner
            .store
            .data_writer()
            .unwrap()
            .query(SqlQuery({
                let room_id = room_id.clone();
                move |c: &rusqlite::Connection| {
                    c.query_row(
                        "SELECT revision FROM agent_rooms WHERE session = ?1",
                        [room_id],
                        |row| row.get(0),
                    )
                    .map_err(Into::into)
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            rev_after_archive,
            rev_before_archive + 2,
            "archiving a default responder must bump revision once for archive and once for clearing default_responder"
        );
        let notified_room =
            tokio::time::timeout(std::time::Duration::from_secs(2), commits.changed())
                .await
                .is_ok_and(|res| res.is_ok());
        assert!(
            notified_room,
            "archiving a local default responder must emit Notification::METADATA for its room"
        );

        let state_after_archive = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert!(state_after_archive.get("defaultResponder").is_none());

        fx.shutdown().await;
    }

    struct OpenedByPlan(String, u64);
    impl maka_event_log::writeback::Statement for OpenedByPlan {
        type Value = ();
        type Output = ();
        fn execute(
            &self,
            c: &rusqlite::Connection,
        ) -> Result<maka_event_log::writeback::Prepared<()>, maka_event_log::StoreError> {
            c.execute(
                "UPDATE session_control SET created_at=?2,
                     configuration=json_set(configuration, '$.scheduleId', 'task-1') WHERE id=?1",
                rusqlite::params![self.0, self.1],
            )?;
            Ok(maka_event_log::writeback::Prepared {
                value: (),
                notification: Default::default(),
                changed: true,
            })
        }
        fn committed(_: ()) {}
        fn isolated_rejection(_: &maka_event_log::StoreError) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn mention_of_an_earlier_check_wakes_the_plan_once() {
        let requests = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = requests.clone();
        let mock = mock_ai(Arc::new(Script::default()), move |_, request, _| {
            seen.lock().unwrap().push(format!("{request:?}"));
            async { super::settings_test_support::reply("ok") }
        })
        .await;
        let fx = Boundary::open(mock, false).await;
        let room = fx
            .mutate(
                "create",
                serde_json::json!({
                    "kind": "room",
                    "title": "Plan Room",
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        let writer = fx.owner.store.data_writer().unwrap();
        let mut checks = Vec::new();
        for at in [1, 2] {
            let check = fx
                .create_session_with_tools("Patrol", &["SessionSend"])
                .await;
            writer.write(OpenedByPlan(check.clone(), at)).await.unwrap();
            checks.push(check);
        }
        for (check, message) in checks.iter().zip(["first", "second"]) {
            fx.mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": { "kind": "add_members", "memberSessionIds": [check] }
                }),
            )
            .await;
            let posted = fx
                .mutate(
                    "send",
                    serde_json::json!({
                        "sessionId": room_id,
                        "message": message,
                        "mentions": [checks[0]],
                    }),
                )
                .await;
            let deliveries = posted["deliveries"].as_array().unwrap();
            assert_eq!(deliveries.len(), 1, "{posted}");
            assert_eq!(deliveries[0]["sessionId"], *check, "{posted}");
            fx.wait_done(
                check,
                &serde_json::json!({ "messageId": deliveries[0]["messageId"] }),
            )
            .await;
        }
        let requests = requests.lock().unwrap();
        let context = requests
            .iter()
            .rev()
            .find_map(|request| request.split("Participants: ").nth(1))
            .expect("the plan is told who is in the Room");
        let participants = context.split("\\n").next().unwrap();
        assert_eq!(participants.matches("Patrol").count(), 1, "{participants}");
        assert!(participants.contains(&checks[1]), "{participants}");
    }

    #[tokio::test]
    async fn default_responder_concurrent_removal_does_not_wake_or_readd_member() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async {
            super::settings_test_support::reply("ok")
        })
        .await;
        let fx = Boundary::open(mock, false).await;

        let room = fx
            .mutate(
                "create",
                serde_json::json!({
                    "kind": "room",
                    "title": "Race Room",
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        let agent_a = fx
            .create_session_with_tools("Bot A", &["SessionSend"])
            .await;
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": { "kind": "add_members", "memberSessionIds": [agent_a] }
            }),
        )
        .await;
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": { "kind": "set_default_responder", "memberSessionId": agent_a }
            }),
        )
        .await;

        let scope = Issuer::default()
            .issue(Identity::Native, CancellationToken::new())
            .unwrap();
        let writer = fx.owner.store.data_writer().unwrap();
        let rooms = fx.owner.rooms().unwrap();
        let key = format!("race_wake_{}", Uuid::new_v4());
        let origin = maka_agent_facts::message::MessageOrigin::Room {
            root_id: None,
            session_id: room_id.clone(),
            message_id: "m_race_1".into(),
            author: maka_agent_facts::room::RoomAuthor::Human,
            reply_to: None,
            mentions: Vec::new(),
            hop_count: Some(0),
        };
        let send_input = maka_agent_api::contract::Send {
            session_id: room_id.clone(),
            message: "in-flight message".into(),
            attachments: Vec::new(),
            quotes: Vec::new(),
            stage_context: None,
            backend: None,
            delivery: Some(maka_agent_api::contract::SendDelivery::Steer),
            expected_run_id: None,
            on_complete: None,
            mentions: Vec::new(),
            reply_to: None,
        };
        let admission = match fx
            .owner
            .prepare_room_wake(
                &agent_a,
                &send_input,
                "in-flight message".to_owned().into(),
                &origin,
                &key,
                &recovery_ref(),
                &scope,
            )
            .await
            .unwrap()
        {
            super::send::PreparedSend::Ready {
                value: super::send::QueuedSend { message_id, .. },
                statement,
            } => (message_id, *statement),
            _ => panic!("expected PreparedSend::Ready"),
        };

        // Owner removes agent_a after the send prepared its wake but before RoomPost commits.
        let removed = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": { "kind": "remove_members", "memberSessionIds": [agent_a] }
                }),
            )
            .await;
        assert_eq!(removed["kind"], "members_removed", "{removed}");

        let artifacts = maka_agent_state::artifacts::ArtifactStore::new(writer.clone());
        let statement = super::RoomPost {
            room: rooms,
            post: maka_agent_state::room::Post {
                session: room_id.clone(),
                id: "m_race_1".into(),
                at: maka_agent_facts::durable::UnixMillis(1000),
                author: maka_agent_facts::room::RoomAuthor::Human,
                content: "in-flight message".to_owned().into(),
                reply_to: None,
                mentions: Vec::new(),
                deliveries: vec![maka_agent_facts::room::RoomDelivery::Accepted {
                    session_id: agent_a.clone(),
                    message_id: admission.0,
                }],
                published_evidence: Vec::new(),
            },
            landmark: None,
            hop: 0,
            owner: fx.owner.run_owner(),
            source: None,
            default_responder_target: Some(agent_a.clone()),
            outgoing_requests: Vec::new(),
            relay_uploads: Vec::new(),
            room_copies: Vec::new(),
            artifacts,
            writer: writer.clone(),
            targets: vec![(
                0,
                super::RoomTarget {
                    admission: admission.1,
                    copies: Vec::new(),
                    uploads: Vec::new(),
                    artifacts: maka_agent_state::artifacts::ArtifactStore::new(writer.clone()),
                    writer: writer.clone(),
                },
            )],
        };
        let committed = writer.write(statement).await.unwrap();
        match committed {
            maka_agent_api::contract::SendResult::Posted { deliveries, .. } => {
                assert!(
                    deliveries.is_empty(),
                    "removed default responder must not receive deliveries: {deliveries:?}"
                );
            }
            _ => panic!("expected SendResult::Posted"),
        }

        let state = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert!(state.get("defaultResponder").is_none(), "{state}");
        assert!(
            !state["members"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["sessionId"] == agent_a),
            "in-flight default post must not re-add removed member: {state}"
        );

        fx.shutdown().await;
    }

    #[tokio::test]
    async fn default_responder_guest_scope_chat_only_rebind_detach_and_remote_cleanup() {
        let mock = mock_ai(Arc::new(Script::default()), |_, _, _| async {
            super::settings_test_support::reply("acknowledged")
        })
        .await;
        let fx = Boundary::open(mock, false).await;

        let room = fx
            .mutate(
                "create",
                serde_json::json!({
                    "kind": "room",
                    "title": "Guest & Remote Room",
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();
        let agent_local = fx
            .create_session_with_tools("Local Agent", &["SessionSend"])
            .await;
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": { "kind": "add_members", "memberSessionIds": [agent_local] }
            }),
        )
        .await;

        let remote_root = "b".repeat(64);
        let remote_session = "remote_1".to_owned();
        let remote_uri = format!("maka://root/{remote_root}/session/{remote_session}");
        let added_remote = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "add_remote_member",
                        "rootId": remote_root,
                        "sessionId": remote_session,
                        "memberTitle": "Remote Agent",
                        "rootName": "Build Host",
                    }
                }),
            )
            .await;
        assert_eq!(added_remote["kind"], "members_added", "{added_remote}");

        let rooms = fx.owner.rooms().unwrap();
        let collab_hash = [1u8; 32];
        let chat_only_hash = [2u8; 32];
        rooms
            .issue_invite(maka_agent_state::room::invite::Invite {
                id: "inv_collab".into(),
                room: room_id.clone(),
                hash: collab_hash,
                label: "collab".into(),
                mode: "collaborate".into(),
                max_uses: 5,
                expires_at: u64::MAX / 2,
            })
            .await
            .unwrap();
        rooms
            .issue_invite(maka_agent_state::room::invite::Invite {
                id: "inv_chat".into(),
                room: room_id.clone(),
                hash: chat_only_hash,
                label: "chat_only".into(),
                mode: "chat_only".into(),
                max_uses: 5,
                expires_at: u64::MAX / 2,
            })
            .await
            .unwrap();
        let collab_membership = rooms
            .redeem(
                "inv_collab".into(),
                collab_hash,
                maka_agent_state::room::invite::Redemption {
                    peer: "peer_collab".into(),
                    join_id: "join_collab".into(),
                    name: "Alice".into(),
                    agent: Some(maka_agent_state::room::invite::AgentHint {
                        title: "Alice Agent".into(),
                        session_id: "guest_local_1".into(),
                    }),
                },
            )
            .await
            .unwrap();
        let chat_only_membership = rooms
            .redeem(
                "inv_chat".into(),
                chat_only_hash,
                maka_agent_state::room::invite::Redemption {
                    peer: "peer_chat".into(),
                    join_id: "join_chat".into(),
                    name: "Bob".into(),
                    agent: None,
                },
            )
            .await
            .unwrap();
        let guest_agent_member = format!("guest_agent_{collab_membership}");

        // 1. Remote default responder: owner wakes remote without fabricating mentions;
        //    guest human skips cross-root default routing and projection hides unreachable remote.
        let set_remote = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": { "kind": "set_default_responder", "memberSessionId": remote_uri }
                }),
            )
            .await;
        assert_eq!(set_remote["defaultResponder"], remote_uri);

        let owner_to_remote = fx
            .mutate(
                "send",
                serde_json::json!({ "sessionId": room_id, "message": "owner ping remote default" }),
            )
            .await;
        let remote_deliveries = owner_to_remote["deliveries"].as_array().unwrap();
        assert_eq!(remote_deliveries.len(), 1, "{owner_to_remote}");
        assert_eq!(remote_deliveries[0]["kind"], "remote_pending");
        assert_eq!(remote_deliveries[0]["sessionId"], remote_session);

        let collab_proj_remote = rooms
            .project(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::projection::RoomRequest::State,
            )
            .await
            .unwrap();
        assert_eq!(
            collab_proj_remote.default_responder, None,
            "guest projection must hide unreachable cross-root default responder"
        );

        let scope = Issuer::default()
            .issue(Identity::Native, CancellationToken::new())
            .unwrap();
        let collab_member = rooms
            .membership("peer_collab", &collab_membership)
            .await
            .unwrap();
        let guest_remote_post = fx
            .owner
            .execute_room_relay_for_test(
                maka_agent_api::contract::Send {
                    session_id: room_id.clone(),
                    message: "guest post with remote default".into(),
                    attachments: Vec::new(),
                    quotes: Vec::new(),
                    stage_context: None,
                    backend: None,
                    delivery: Some(maka_agent_api::contract::SendDelivery::Queue),
                    expected_run_id: None,
                    on_complete: None,
                    mentions: Vec::new(),
                    reply_to: None,
                },
                &recovery_ref(),
                &scope,
                super::cross_root::RoomRelay {
                    source: super::cross_root::RelaySource::Member(collab_member.clone()),
                    author: maka_agent_facts::room::RoomAuthor::GuestHuman {
                        membership_id: collab_membership.clone(),
                        display_name: "Alice".into(),
                    },
                    hop: 0,
                    chat_only: false,
                    uploads: Vec::new(),
                    attachment_refs: Vec::new(),
                },
            )
            .await
            .unwrap();
        match guest_remote_post {
            maka_agent_api::contract::SendResult::Posted { deliveries, .. } => {
                assert!(
                    deliveries.is_empty(),
                    "guest human must not trigger cross-root remote default responder: {deliveries:?}"
                );
            }
            _ => panic!("unexpected guest remote post result"),
        }

        let wm_before_remove_remote = collab_member
            .watermark(&fx.owner.store.data_writer().unwrap())
            .await
            .unwrap();
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": {
                    "kind": "remove_remote_member",
                    "rootId": remote_root,
                    "sessionId": remote_session,
                }
            }),
        )
        .await;
        let state_after_remote_remove = fx
            .query("roomState", serde_json::json!({ "sessionId": room_id }))
            .await;
        assert!(state_after_remote_remove.get("defaultResponder").is_none());
        let wm_after_remove_remote = collab_member
            .watermark(&fx.owner.store.data_writer().unwrap())
            .await
            .unwrap();
        assert!(
            wm_after_remove_remote.revision > wm_before_remove_remote.revision,
            "removing remote default responder must advance guest watermark revision"
        );

        // 2. Local default responder: projected to collaborate guest, hidden from chat_only guest,
        //    woken by collaborate guest post, suppressed for chat_only guest post.
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": { "kind": "set_default_responder", "memberSessionId": agent_local }
            }),
        )
        .await;

        let collab_proj_local = rooms
            .project(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::projection::RoomRequest::State,
            )
            .await
            .unwrap();
        assert!(
            collab_proj_local.default_responder.is_some(),
            "collaborate guest should see projected local default responder"
        );
        let chat_only_proj = rooms
            .project(
                "peer_chat",
                &chat_only_membership,
                maka_agent_state::room::projection::RoomRequest::State,
            )
            .await
            .unwrap();
        assert_eq!(
            chat_only_proj.default_responder, None,
            "chat_only guest projection must hide default responder"
        );

        let collab_local_post = fx
            .owner
            .execute_room_relay_for_test(
                maka_agent_api::contract::Send {
                    session_id: room_id.clone(),
                    message: "collab guest wakes local default".into(),
                    attachments: Vec::new(),
                    quotes: Vec::new(),
                    stage_context: None,
                    backend: None,
                    delivery: Some(maka_agent_api::contract::SendDelivery::Queue),
                    expected_run_id: None,
                    on_complete: None,
                    mentions: Vec::new(),
                    reply_to: None,
                },
                &recovery_ref(),
                &scope,
                super::cross_root::RoomRelay {
                    source: super::cross_root::RelaySource::Member(collab_member.clone()),
                    author: maka_agent_facts::room::RoomAuthor::GuestHuman {
                        membership_id: collab_membership.clone(),
                        display_name: "Alice".into(),
                    },
                    hop: 0,
                    chat_only: false,
                    uploads: Vec::new(),
                    attachment_refs: Vec::new(),
                },
            )
            .await
            .unwrap();
        let woken_msg_id = match collab_local_post {
            maka_agent_api::contract::SendResult::Posted { deliveries, .. } => {
                assert_eq!(deliveries.len(), 1, "{deliveries:?}");
                match &deliveries[0] {
                    maka_agent_facts::room::RoomDelivery::Accepted {
                        session_id,
                        message_id,
                    } => {
                        assert_eq!(session_id, &agent_local);
                        message_id.clone()
                    }
                    other => panic!("expected Accepted delivery, got {other:?}"),
                }
            }
            _ => panic!("unexpected collab local post"),
        };
        fx.wait_done(
            &agent_local,
            &serde_json::json!({ "messageId": woken_msg_id }),
        )
        .await;

        let chat_only_member = rooms
            .membership("peer_chat", &chat_only_membership)
            .await
            .unwrap();
        let chat_only_post = fx
            .owner
            .execute_room_relay_for_test(
                maka_agent_api::contract::Send {
                    session_id: room_id.clone(),
                    message: "chat_only guest must not wake default".into(),
                    attachments: Vec::new(),
                    quotes: Vec::new(),
                    stage_context: None,
                    backend: None,
                    delivery: Some(maka_agent_api::contract::SendDelivery::Queue),
                    expected_run_id: None,
                    on_complete: None,
                    mentions: Vec::new(),
                    reply_to: None,
                },
                &recovery_ref(),
                &scope,
                super::cross_root::RoomRelay {
                    source: super::cross_root::RelaySource::Member(chat_only_member),
                    author: maka_agent_facts::room::RoomAuthor::GuestHuman {
                        membership_id: chat_only_membership.clone(),
                        display_name: "Bob".into(),
                    },
                    hop: 0,
                    chat_only: true,
                    uploads: Vec::new(),
                    attachment_refs: Vec::new(),
                },
            )
            .await
            .unwrap();
        match chat_only_post {
            maka_agent_api::contract::SendResult::Posted { deliveries, .. } => {
                assert!(deliveries.is_empty(), "{deliveries:?}")
            }
            _ => panic!("unexpected chat_only post"),
        }

        // 3. Guest agent as default responder: implicit outbox wake without persisted mention,
        //    pure rename preserves default, rebind / Detach / revoke clear default.
        let set_guest_agent = fx
            .mutate(
                "roomManage",
                serde_json::json!({
                    "sessionId": room_id,
                    "action": {
                        "kind": "set_default_responder",
                        "memberSessionId": guest_agent_member,
                    }
                }),
            )
            .await;
        assert_eq!(set_guest_agent["defaultResponder"], guest_agent_member);

        let owner_to_guest_agent = fx
            .mutate(
                "send",
                serde_json::json!({ "sessionId": room_id, "message": "owner wakes default guest agent" }),
            )
            .await;
        let ga_deliveries = owner_to_guest_agent["deliveries"].as_array().unwrap();
        assert_eq!(ga_deliveries.len(), 1, "{owner_to_guest_agent}");
        assert_eq!(ga_deliveries[0]["kind"], "accepted");
        assert_eq!(ga_deliveries[0]["sessionId"], guest_agent_member);

        // Pure rename (same session_hint) keeps default_responder intact.
        rooms
            .project(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::projection::RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Alice Agent Renamed".into()),
                    agent_session_hint: Some("guest_local_1".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            rooms
                .active_default_responder(&room_id)
                .await
                .unwrap()
                .as_deref(),
            Some(guest_agent_member.as_str()),
            "pure guest agent rename must preserve default_responder"
        );

        // Rebinding to a different session clears default_responder so the guest cannot hijack it.
        rooms
            .project(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::projection::RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Alice Other Agent".into()),
                    agent_session_hint: Some("guest_local_2".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            rooms.active_default_responder(&room_id).await.unwrap(),
            None,
            "rebinding guest agent to a new session must clear default_responder"
        );

        // Re-set default to guest_agent, then Detach via CoreRequest -> must clear default.
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": {
                    "kind": "set_default_responder",
                    "memberSessionId": guest_agent_member,
                }
            }),
        )
        .await;
        rooms
            .guest_core(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::core::CoreRequest::Detach {
                    session_id: "guest_local_2".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(
            rooms.active_default_responder(&room_id).await.unwrap(),
            None,
            "CoreRequest::Detach must clear default_responder"
        );

        // Re-bind, re-set default, then revoke guest membership -> must clear default.
        rooms
            .project(
                "peer_collab",
                &collab_membership,
                maka_agent_state::room::projection::RoomRequest::UpdateAgentBinding {
                    agent_title: Some("Alice Agent 3".into()),
                    agent_session_hint: Some("guest_local_3".into()),
                },
            )
            .await
            .unwrap();
        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": {
                    "kind": "set_default_responder",
                    "memberSessionId": guest_agent_member,
                }
            }),
        )
        .await;
        rooms.revoke_member(&collab_membership, None).await.unwrap();
        assert_eq!(
            rooms.active_default_responder(&room_id).await.unwrap(),
            None,
            "revoking guest membership must clear default_responder"
        );

        fx.shutdown().await;
    }

    #[tokio::test]
    async fn room_send_requires_structured_mentions_to_wake_teammate() {
        let target_ids = Arc::new(std::sync::Mutex::new(Option::<(String, String)>::None));
        let target_ids_cb = Arc::clone(&target_ids);
        let seen_prompts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_prompts_cb = Arc::clone(&seen_prompts);

        let mock = mock_ai(Arc::new(Script::default()), move |_, req, n| {
            let prompt = super::settings_test_support::last_user(&req).to_owned();
            let after_tools = super::settings_test_support::tools_after_last_user(&req);
            seen_prompts_cb.lock().unwrap().push(prompt.clone());
            let ids = target_ids_cb.lock().unwrap().clone();
            async move {
                let body = prompt
                    .rsplit_once("</room_context>")
                    .map_or(prompt.as_str(), |(_, tail)| tail);
                if after_tools == 0
                    && let Some((room_id, teammate)) = ids
                {
                    if body.contains("TRIGGER_PLAIN") {
                        return super::settings_test_support::tool_call(
                            format!("call-plain-{n}"),
                            "SessionSend",
                            serde_json::json!({
                                "sessionId": room_id,
                                "message": "@Teammate please check",
                            }),
                        );
                    }
                    if body.contains("TRIGGER_MENTIONS") {
                        return super::settings_test_support::tool_call(
                            format!("call-mentions-{n}"),
                            "SessionSend",
                            serde_json::json!({
                                "sessionId": room_id,
                                "message": "@Teammate please check",
                                "mentions": [teammate],
                            }),
                        );
                    }
                }
                super::settings_test_support::reply("acknowledged")
            }
        })
        .await;
        let fx = Boundary::open(mock, false).await;

        let room = fx
            .mutate(
                "create",
                serde_json::json!({
                    "kind": "room",
                    "title": "Structured Mention Room",
                    "labels": [],
                    "workspace": { "kind": "directory", "path": fx.ws_path },
                }),
            )
            .await;
        let room_id = room["session"]["id"].as_str().unwrap().to_owned();

        let sender = fx
            .create_session_with_tools("Sender", &["SessionSend"])
            .await;
        let teammate = fx
            .create_session_with_tools("Teammate", &["SessionSend"])
            .await;

        *target_ids.lock().unwrap() = Some((room_id.clone(), teammate.clone()));

        fx.mutate(
            "roomManage",
            serde_json::json!({
                "sessionId": room_id,
                "action": {
                    "kind": "add_members",
                    "memberSessionIds": [sender, teammate]
                }
            }),
        )
        .await;

        let rooms = fx.owner.rooms().unwrap();

        let trigger_sender = |marker: &str| {
            let fx = &fx;
            let room_id = room_id.clone();
            let sender = sender.clone();
            let marker = marker.to_owned();
            async move {
                let sent = fx
                    .mutate(
                        "send",
                        serde_json::json!({
                            "sessionId": room_id,
                            "message": marker,
                            "mentions": [sender],
                        }),
                    )
                    .await;
                let delivery_msg = sent["deliveries"][0]["messageId"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                fx.wait_done(&sender, &serde_json::json!({ "messageId": delivery_msg }))
                    .await;
            }
        };

        let latest_room_message = || {
            let rooms = rooms.clone();
            let room_id = room_id.clone();
            async move {
                rooms
                    .page(room_id, None, maka_agent_facts::room::RoomPosition::Tail, 1)
                    .await
                    .unwrap()
                    .items
                    .pop()
                    .expect("expected latest room message")
            }
        };

        trigger_sender("TRIGGER_PLAIN").await;
        let plain_post = latest_room_message().await;
        assert_eq!(plain_post.content.text, "@Teammate please check");
        assert!(plain_post.mentions.is_empty());
        assert!(
            plain_post.deliveries.is_empty(),
            "plain-text @Name must not wake teammate: {:?}",
            plain_post.deliveries
        );

        let prompts = seen_prompts.lock().unwrap().clone();
        assert!(
            prompts.iter().any(|p| {
                p.contains("To wake another member, pass their ID from Participants in mentions")
                    && p.contains("plain-text @Name in message does not wake members")
            }),
            "expected room_context structured mentions hint: {prompts:?}"
        );

        trigger_sender("TRIGGER_MENTIONS").await;
        let mentioned_post = latest_room_message().await;
        assert_eq!(mentioned_post.content.text, "@Teammate please check");
        assert_eq!(mentioned_post.mentions, vec![teammate.clone()]);
        assert_eq!(
            mentioned_post.deliveries.len(),
            1,
            "{:?}",
            mentioned_post.deliveries
        );
        let woken_teammate_msg = match &mentioned_post.deliveries[0] {
            maka_agent_facts::room::RoomDelivery::Accepted {
                session_id,
                message_id,
            } => {
                assert_eq!(session_id, &teammate);
                message_id.clone()
            }
            other => panic!("expected Accepted delivery for teammate, got {other:?}"),
        };
        fx.wait_done(
            &teammate,
            &serde_json::json!({ "messageId": woken_teammate_msg }),
        )
        .await;

        fx.shutdown().await;
    }
}
