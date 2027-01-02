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

use crate::executor::CatalogRead;
use crate::owner::resolve_session;
use crate::{contract::*, owner::Owner};
use futures_util::future::BoxFuture;
use maka_agent_api::session::StoredSessionConfiguration;
use maka_event_log::sessions::{CatalogScope, CatalogSelection, SessionRecord};
use maka_host_runtime::application::{Context, Handler, HandlerError, HandlerResult, HandlerValue};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::sync::Arc;

mod catalog;
mod worker_progress;
use catalog::{
    CATALOG_REFRESH_MIN_INTERVAL, catalog_page, catalog_structure_revision, session_metadata,
    wait_for_catalog_refresh, watch_session_metadata,
};
pub(crate) use catalog::{summary, summary_for};

pub(crate) mod delivery;
mod diagnostics;
pub(crate) mod history;
mod preview;

pub(crate) struct Agent(pub Arc<Owner>);
struct CallArgs {
    method: String,
    owner: Arc<Owner>,
    input: Value,
    context: Context,
}

impl Handler for Agent {
    fn call(
        &self,
        method: String,
        input: Value,
        context: Context,
    ) -> BoxFuture<'static, HandlerResult> {
        let mut args = Some(CallArgs {
            method: method.clone(),
            owner: self.0.clone(),
            input,
            context,
        });
        // Match synchronously and box each RPC behind an out-of-line helper so
        // neither dispatch nor polling accumulates unrelated method frames.
        match method.as_str() {
            "lookupSubmission" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .lookup_submission(decode(input)?, context.scope())
                        .await?,
                )
            }),
            // session mutations
            "withdrawSubmission" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .withdraw_submission(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "submitMessage" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .submit_message(decode(input)?, operation, context.scope(), context.caller())
                    .await?
                    .complete(&context)
            }),
            "send" => box_rpc(&mut args, |owner, input, context| async move {
                let input: Send = decode(input).map_err(HandlerError::from)?;
                let operation = context
                    .operation()
                    .ok_or("agent_mutation_required")
                    .map_err(HandlerError::from)?;
                match context.native_context::<crate::owner::joined_rooms::Ingress>() {
                    Some(ingress) => {
                        crate::owner::box_future(|| owner.room_ingress(input, &context, &ingress))
                            .await
                    }
                    None => {
                        crate::owner::box_future(|| {
                            owner.send(input, operation, context.scope(), context.caller())
                        })
                        .await
                    }
                }
                .map_err(HandlerError::from)?
                .complete(&context)
                .map_err(HandlerError::from)
            }),
            "create" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .create(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "openBaka" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .open_baka(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "respond" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .respond(decode(input)?, operation, &context)
                    .await?
                    .complete(&context)
            }),
            "metadata" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .metadata(decode(input)?, context.scope(), operation)
                    .await?
                    .complete(&context)
            }),
            "changeSessionWorkspace" => {
                handler_rpc(&mut args, |owner, input, context| async move {
                    owner
                        .change_session_workspace(decode(input)?, context.scope())
                        .await?
                        .complete(&context)
                })
            }
            "sessionWorkspaceAvailable" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    encode(
                        owner
                            .session_workspace_available(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "selectBackend" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .select_backend(decode(input)?, context.scope(), operation)
                    .await?
                    .complete(&context)
            }),
            "setCompactionPrompt" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .set_compaction_prompt(decode(input)?, operation)
                    .await?
                    .complete(&context)
            }),
            "setSystemPrompt" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .set_system_prompt(decode(input)?, context.scope(), operation)
                    .await?
                    .complete(&context)
            }),
            "import" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .import(decode(input)?, operation.clone(), context.scope())
                    .await?
                    .complete(&context)
            }),
            "prepareCheckpoint" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .prepare_checkpoint(decode(input)?, operation, context.scope())
                        .await?,
                )
            }),
            "activateCheckpoint" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .activate_checkpoint(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "restoreSessionCheckpoint" => {
                handler_rpc(&mut args, |owner, input, context| async move {
                    let operation = context.operation().ok_or("agent_mutation_required")?;
                    owner
                        .restore_session_checkpoint(decode(input)?, operation, context.scope())
                        .await?
                        .complete(&context)
                })
            }
            "fork" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .fork(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "compact" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .compact(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "continueRun" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .continue_run(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "changeSession" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .change_session(decode(input)?, operation)
                    .await?
                    .complete(&context)
            }),
            "markRead" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .mark_read_canonical(decode(input)?, operation)
                    .await?
                    .complete(&context)
            }),
            "editQueue" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .edit_queue(decode(input)?, operation, context.scope(), context.caller())
                    .await?
                    .complete(&context)
            }),
            "sessionCreate" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .session_create_tool(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "sessionSend" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .session_send_tool(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            maka_agent_api::contract::cross_root::READ => {
                handler_rpc(&mut args, |owner, input, context| async move {
                    encode(
                        owner
                            .read_root_resource(
                                decode(input)?,
                                context.scope(),
                                context.caller().and_then(
                                    maka_host_runtime::application::Caller::authenticated_root,
                                ),
                            )
                            .await?,
                    )
                    .map(HandlerValue::Json)
                })
            }
            maka_agent_api::contract::cross_root::LIST => {
                handler_rpc(&mut args, |owner, input, context| async move {
                    encode(
                        owner
                            .list_root_sessions(
                                decode(input)?,
                                context.scope(),
                                context.caller().and_then(
                                    maka_host_runtime::application::Caller::authenticated_root,
                                ),
                            )
                            .await?,
                    )
                    .map(HandlerValue::Json)
                })
            }
            maka_agent_api::contract::cross_root::DELIVER => {
                handler_rpc(&mut args, |owner, input, context| async move {
                    let operation = context.operation().ok_or("agent_mutation_required")?;
                    owner
                        .deliver_root_operation(
                            decode(input)?,
                            operation,
                            context.scope(),
                            context.caller().and_then(
                                maka_host_runtime::application::Caller::authenticated_root,
                            ),
                            context.attachments(),
                        )
                        .await?
                        .complete(&context)
                })
            }
            "sessionStop" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .session_stop_tool(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "sessionManage" => handler_rpc(&mut args, |owner, input, context| async move {
                let input: SessionManageInput = decode(input)?;
                if context
                    .caller()
                    .and_then(maka_host_runtime::application::Caller::authenticated_root)
                    .is_some()
                    && matches!(
                        input.action,
                        SessionManageAction::JoinRoom { .. }
                            | SessionManageAction::CreateRoomInvite { .. }
                            | SessionManageAction::RevokeRoomInvite { .. }
                            | SessionManageAction::RoomDetachGuestAgent { .. }
                            | SessionManageAction::LeaveRoom
                    )
                {
                    return Err("Room invite and membership changes require a local caller".into());
                }
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .session_manage_tool(input, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "stop" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                let input: Stop = decode(input)?;
                owner
                    .prepare_stop_run(&input.session_id, input.run_id, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            // state mutations
            "executorSetup" => handler_rpc(&mut args, |owner, input, context| async move {
                owner.executor_setup(decode(input)?, context).await
            }),
            "changeMemory" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.change_memory(decode(input)?, context.scope()).await?)
            }),
            "manageMemoryList" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .manage_memory_list(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "manageMemory" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.manage_memory(decode(input)?, context.scope()).await?)
            }),
            "saveRole" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.save_role(decode(input)?, context.scope()).await?)
            }),
            "deleteRole" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.delete_role(decode(input)?, context.scope()).await?)
            }),
            "agentRole" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .agent_role_tool(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "project" => handler_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                owner
                    .project(decode(input)?, context.scope())
                    .await?
                    .complete(&context)
            }),
            "changeSessionGroup" => handler_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                owner
                    .change_session_group(decode(input)?, context.scope())
                    .await?
                    .complete(&context)
            }),
            "changeGoal" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .goal_change(decode(input)?, operation.clone(), context.scope())
                    .await?
                    .complete(&context)
            }),
            "schedule" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .schedule_change(decode(input)?, operation.clone(), context.scope())
                    .await?
                    .complete(&context)
            }),
            "testScheduleScript" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .test_schedule_script(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "saveFile" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.save_file(decode(input)?, &context).await?)
            }),
            "snapshotPatch" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .snapshot_patch(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "uploadAttachment" => handler_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                owner
                    .upload_attachment(decode(input)?, &context)
                    .await?
                    .complete(&context)
            }),
            // history
            "history" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::read(&owner, context.scope(), decode(input)?).await?)
            }),
            "roomInvites" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_invites(decode(input)?, context.scope()).await?)
            }),
            "createRoomInvite" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .create_room_invite(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "revokeRoomInvite" => json_rpc(&mut args, |owner, input, context| async move {
                owner
                    .revoke_room_invite(decode(input)?, context.scope())
                    .await?;
                encode(true)
            }),
            "previewRoomInvite" => json_rpc(&mut args, |owner, input, _| async move {
                let PreviewRoomInvite { uri } = decode(input)?;
                encode(owner.network()?.preview(&uri).await?)
            }),
            "joinedRooms" => json_rpc(&mut args, |owner, input, context| async move {
                let JoinedRoomsRead {} = decode(input)?;
                encode(owner.joined_rooms(context.scope()).await?)
            }),
            "joinRoom" => json_rpc(&mut args, |owner, input, context| async move {
                let input: JoinRoom = decode(input)?;
                let new_agent = input.new_agent;
                encode(
                    owner
                        .join_room(
                            input,
                            crate::RoomJoinSource::JoinRoom { new_agent },
                            context.scope(),
                        )
                        .await?,
                )
            }),
            "leaveRoom" => handler_rpc(&mut args, |owner, input, context| async move {
                let LeaveRoom {
                    session_id,
                    archive_agent,
                } = decode(input)?;
                if archive_agent {
                    owner
                        .leave_and_archive(&session_id, context.scope())
                        .await?
                        .complete(&context)
                } else {
                    owner.leave_room(&session_id, context.scope()).await?;
                    encode(true).map(HandlerValue::Json)
                }
            }),
            "roomPost" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                let post: PostToRoom = decode(input)?;
                let member = owner.joined_room(&post.session_id, context.scope()).await?;
                owner
                    .send_joined(member, post, &[], operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "watchRoom" => json_rpc(&mut args, |owner, input, context| async move {
                owner.watch_room(decode(input)?, &context).await
            }),
            "roomState" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_state(decode(input)?, context.scope()).await?)
            }),
            "roomCore" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_core(decode(input)?, context.scope()).await?)
            }),
            "roomSearch" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_search(decode(input)?, context.scope()).await?)
            }),
            "roomManage" => handler_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                owner
                    .room_manage(decode(input)?, operation, context.scope())
                    .await?
                    .complete(&context)
            }),
            "observe" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::observation(&owner, context.scope(), decode(input)?).await?)
            }),
            "historyLandmarks" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::landmarks(&owner, context.scope(), decode(input)?).await?)
            }),
            "starredReplies" => json_rpc(&mut args, |owner, input, context| async move {
                let input: SessionRead = decode(input)?;
                encode(history::stars::read(&owner, context.scope(), &input.session_id).await?)
            }),
            "watchStarredReplies" => json_rpc(&mut args, |owner, input, context| async move {
                let input: SessionRead = decode(input)?;
                history::stars::watch(&owner, &context, input.session_id).await
            }),
            "setReplyStarred" => handler_rpc(&mut args, |owner, input, context| async move {
                let change = history::stars::set(&owner, context.scope(), decode(input)?).await?;
                context.complete_change(Value::Bool(true), change)
            }),
            "historyPrompt" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::prompt(&owner, context.scope(), decode(input)?).await?)
            }),
            "historyRequests" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::requests(&owner, context.scope(), decode(input)?).await?)
            }),
            "historyRequestContext" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::request_context(&owner, context.scope(), decode(input)?).await?)
            }),
            "historyTranscript" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::transcript(&owner, context.scope(), decode(input)?).await?)
            }),
            "historyImages" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::images(&owner, context.scope(), decode(input)?).await?)
            }),
            "search" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::search(&owner, context.scope(), decode(input)?).await?)
            }),
            "source" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::source(&owner, context.scope(), decode(input)?).await?)
            }),
            "toolImage" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::tool_image(&owner, context.scope(), decode(input)?).await?)
            }),
            "attachmentIsImage" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::attachment_is_image(&owner, context.scope(), decode(input)?).await?)
            }),
            "attachmentDescriptor" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    history::attachment_descriptor(&owner, context.scope(), decode(input)?).await?,
                )
            }),
            "attachmentImage" => json_rpc(&mut args, |owner, input, context| async move {
                encode(history::attachment_image(&owner, context.scope(), decode(input)?).await?)
            }),
            "watch" => json_rpc(&mut args, |owner, input, context| async move {
                delivery::watch(&owner, decode(input)?, &context).await
            }),
            // sessions
            "roles" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.roles(decode(input)?, context.scope()).await?)
            }),
            "watchRoles" => json_rpc(&mut args, |owner, input, context| async move {
                let input: maka_agent_api::role::RolesRead = decode(input)?;
                let mut changes = owner.role_changes();
                let mut control_changes = owner
                    .store
                    .subscribe_control_changes()
                    .map_err(|_| "roles_observation_closed")?;
                let mut remote_changes = owner.remote_inference.catalog_changes();
                let mut last_fp: Option<String> = None;
                let mut poll = tokio::time::interval(std::time::Duration::from_millis(3000));
                poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    changes.borrow_and_update();
                    control_changes.borrow_and_update();
                    remote_changes.borrow_and_update();
                    let fp = owner.roles_fingerprint(&input, context.scope()).await?;
                    if last_fp.as_deref() != Some(fp.as_str()) {
                        let view = owner.roles(input.clone(), context.scope()).await?;
                        last_fp = Some(fp);
                        context.emit(encode(view)?).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => {
                            return Err("roles_observation_cancelled".into());
                        }
                        result = changes.changed() => {
                            result.map_err(|_| "roles_observation_closed")?;
                        }
                        result = control_changes.changed() => {
                            result.map_err(|_| "roles_observation_closed")?;
                        }
                        result = remote_changes.changed() => {
                            result.map_err(|_| "roles_observation_closed")?;
                        }
                        _ = poll.tick() => {}
                    }
                }
            }),
            "role" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.role(decode(input)?, context.scope()).await?)
            }),
            "work" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.work(decode(input)?, context.scope()).await?)
            }),
            "workReadiness" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.work_readiness(decode(input)?).await?)
            }),
            "sessionList" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .session_list_tool(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "sessionRead" => json_rpc(&mut args, |owner, input, context| async move {
                let input: SessionReadInput = decode(input)?;
                encode(match input.view {
                    SessionTranscriptView::Source => SessionReadResult::Source(
                        history::session_source(&owner, context.scope(), input).await?,
                    ),
                    _ => SessionReadResult::Overview(Box::new(
                        owner.session_read_tool(input, context.scope()).await?,
                    )),
                })
            }),
            "roomSpaceObserve" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_space_observe(decode(input)?, &context).await?)
            }),
            "roomSpaceAct" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.room_space_act(decode(input)?, &context).await?)
            }),
            "roomSpaceConnect" => json_rpc(&mut args, |owner, input, context| async move {
                owner.room_space_connect(decode(input)?, context).await?;
                Ok(Value::Null)
            }),
            "roomSpaceSend" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.room_space_send(decode(input)?)?)
            }),
            "list" => json_rpc(&mut args, |owner, input, context| async move {
                encode(catalog_page(&owner, &decode(input)?, &context.scope().cancellation).await?)
            }),
            "sessionMetadata" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(session_metadata(&owner, &decode(input)?).await?)
            }),
            "watchSessionMetadata" => json_rpc(&mut args, |owner, input, context| async move {
                watch_session_metadata(&owner, &decode(input)?, &context).await?;
                Ok(Value::Null)
            }),
            "catalog" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    let mut input: List = decode(input)?;
                    let mut changes = owner
                        .durable
                        .subscribe()
                        .map_err(|error| error.to_string())?;
                    let mut physical = owner.physical_changes();
                    let mut structure_revision = None;
                    let mut physical_changed = false;
                    loop {
                        // Observe notifications before reading so a racing commit
                        // remains available to wake the next attempt.
                        changes.borrow_and_update();
                        physical_changed |= physical.borrow_and_update().has_changed();
                        let next_structure = catalog_structure_revision(&owner, &input).await?;
                        let unchanged = structure_revision.as_ref() == Some(&next_structure);
                        if !unchanged || physical_changed {
                            let page =
                                catalog_page(&owner, &input, &context.scope().cancellation).await?;
                            structure_revision = Some(next_structure);
                            if !matches!(input.position, SessionPosition::Start) {
                                input.position = page.sessions.first().map_or(
                                    SessionPosition::Start,
                                    |session| SessionPosition::At {
                                        cursor: session.id.clone(),
                                    },
                                );
                            }
                            context.emit(encode(page)?).await?;
                            physical_changed = false;
                        }
                        let throttle_until =
                            Some(tokio::time::Instant::now() + CATALOG_REFRESH_MIN_INTERVAL);
                        wait_for_catalog_refresh(
                            &mut changes,
                            &mut physical,
                            &mut physical_changed,
                            &context.scope().cancellation,
                            throttle_until,
                        )
                        .await?;
                    }
                })
            }
            "recall" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.recall.query(decode(input)?, &context).await?)
            }),
            "imports" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.imports(decode(input)?, context.scope()).await?)
            }),
            "importDirectories" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .import_directories(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "projects" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.projects(decode(input)?).await?)
            }),
            "sessionGroups" => json_rpc(&mut args, |owner, input, _context| async move {
                let _: SessionGroupsRead = decode(input)?;
                encode(owner.session_groups().await?)
            }),
            "watchSessionGroups" => json_rpc(&mut args, |owner, input, context| async move {
                let _: SessionGroupsRead = decode(input)?;
                let mut changes = owner
                    .store
                    .subscribe_topic(maka_event_log::CommitTopic::SessionGroups);
                let mut revision: Option<String> = None;
                loop {
                    changes.borrow_and_update();
                    let view = owner.session_groups().await?;
                    if revision.as_deref() != Some(view.revision.as_str()) {
                        revision = Some(view.revision.clone());
                        context.emit(encode(view)?).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => {
                            return Err("agent_observation_cancelled".into());
                        }
                        result = changes.changed() => {
                            result.map_err(|_| "agent_observation_closed")?;
                        }
                    }
                }
            }),
            "tools" => json_rpc(&mut args, |owner, _input, context| async move {
                encode(owner.tool_names(context.scope()).await?)
            }),
            "continuationAvailability" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .continuation_availability(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "execution" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.execution(decode(input)?, context.scope()).await?)
            }),
            "compactionPrompt" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.compaction_prompt(decode(input)?).await?)
            }),
            "systemPrompt" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.system_prompt(decode(input)?).await?)
            }),
            "queue" => json_rpc(&mut args, |owner, input, _context| async move {
                let input: SessionRead = decode(input)?;
                encode(owner.queue(&input.session_id).await?)
            }),
            "queueMessage" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.queue_message(decode(input)?).await?)
            }),
            "pendingInteractions" => json_rpc(&mut args, |owner, input, context| async move {
                let input: SessionRead = decode(input)?;
                owner
                    .require_interaction_access(context.scope(), &input.session_id)
                    .await?;
                encode(owner.pending_interactions(&input.session_id).await?)
            }),
            "interaction" => json_rpc(&mut args, |owner, input, context| async move {
                let input: InteractionRead = decode(input)?;
                owner
                    .require_interaction_access(context.scope(), &input.session_id)
                    .await?;
                encode(
                    owner
                        .interaction(&input.session_id, &input.request_id)
                        .await?,
                )
            }),
            "hostPermissions" => json_rpc(&mut args, |owner, input, _context| async move {
                let input: HostPermissionsRead = decode(input)?;
                use maka_agent_facts::interaction::SystemPermissionGrant::{
                    Accessibility, ScreenRecording,
                };
                use maka_computer_use::system_permission as os;
                let state_domain = owner.data_source.state_domain.clone();
                let snapshot = tokio::task::spawn_blocking(move || {
                    let supported = os::supported();
                    let (application, bundle) = os::application();
                    let required = input
                        .grants
                        .as_deref()
                        .unwrap_or(&[Accessibility, ScreenRecording]);
                    let grants = os::states(required)?
                        .into_iter()
                        .map(|(grant, state)| HostGrantState { grant, state })
                        .collect();
                    Ok::<_, String>(HostPermissions {
                        state_domain,
                        supported,
                        application,
                        bundle_path: bundle.and_then(|p| p.into_os_string().into_string().ok()),
                        grants,
                    })
                })
                .await
                .map_err(|e| e.to_string())??;
                encode(snapshot)
            }),
            "systemPermissionStatus" => json_rpc(&mut args, |owner, input, context| async move {
                let input: InteractionRead = decode(input)?;
                owner
                    .require_interaction_access(context.scope(), &input.session_id)
                    .await?;
                encode(owner.system_permission_status(input).await?)
            }),
            "requestSystemPermission" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .request_system_permission(decode(input)?, context.scope())
                        .await?,
                )
            }),
            // models
            "externalAgents" => json_rpc(&mut args, |owner, input, context| async move {
                let input: maka_agent_api::external::ExternalAgentsRead = decode(input)?;
                encode(
                    owner
                        .external_agents(input.inspect, input.refresh, context.scope())
                        .await?,
                )
            }),
            "externalAcpCandidates" => json_rpc(&mut args, |owner, input, context| async move {
                let input: maka_agent_api::external::ExternalAcpCandidatesRead = decode(input)?;
                encode(
                    owner
                        .external_acp_candidates(input.probe, context.scope())
                        .await?,
                )
            }),
            "testExternalAcpAgent" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                let input: maka_agent_api::external::ExternalAcpTestRead = decode(input)?;
                encode(
                    owner
                        .test_external_acp_agent(
                            input,
                            context.caller().and_then(
                                maka_host_runtime::application::Caller::authenticated_root,
                            ),
                            context.scope(),
                        )
                        .await?,
                )
            }),
            "externalUsageLimits" => json_rpc(&mut args, |owner, input, context| async move {
                let input: maka_agent_api::external::ExternalUsageLimitsRead = decode(input)?;
                owner
                    .external_usage_limits(input.runtime, input.refresh, context.scope())
                    .await
            }),
            "executors" => json_rpc(&mut args, |owner, input, _context| async move {
                let _: ExecutorsRead = decode(input)?;
                encode(Executors {
                    setup: owner
                        .settings
                        .executors
                        .iter()
                        .filter(|choice| choice.setup.is_some())
                        .map(|choice| choice.name.clone())
                        .collect(),
                    executors: owner.executors.names(),
                })
            }),
            "watchModels" => json_rpc(&mut args, |owner, input, context| async move {
                let input: maka_agent_api::contract::ModelsWatch = decode(input)?;
                let mut changes = owner.executors.external_catalog_changes();
                let mut remote = owner.remote_inference.catalog_changes();
                let mut online = owner.remote_inference.subscribe_online();
                let mut read = CatalogRead::Refresh;
                let root = owner
                    .store
                    .owned_root()
                    .map_err(|error| error.to_string())?;
                let mut configuration = root.capability_changes();
                loop {
                    configuration.borrow_and_update();
                    remote.borrow_and_update();
                    context
                        .emit(encode(
                            owner
                                .models_page(
                                    input.query.clone(),
                                    input.limit,
                                    None,
                                    read,
                                    &context.scope().cancellation,
                                )
                                .await?,
                        )?)
                        .await?;
                    read = tokio::select! { biased;
                        () = context.scope().cancellation.cancelled() => return Err("agent_model_observation_cancelled".into()),
                        result = configuration.changed() => {
                            result.map_err(|_| "agent_model_observation_closed")?;
                            CatalogRead::Refresh
                        }
                        result = remote.changed() => {
                            result.map_err(|_| "agent_model_observation_closed")?;
                            CatalogRead::Snapshot
                        }
                        result = async {
                            match online.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        } => {
                            match result {
                                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                    CatalogRead::Refresh
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                    online = None;
                                    CatalogRead::Snapshot
                                }
                            }
                        }
                        result = changes.changed() => result.map_err(|_| "agent_model_observation_closed")?,
                    };
                }
            }),
            "models" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .models(decode(input)?, &context.scope().cancellation)
                        .await?,
                )
            }),
            "model" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .model(
                            &decode::<maka_agent_api::contract::ModelRead>(input)?.backend,
                            &context.scope().cancellation,
                        )
                        .await?,
                )
            }),
            "loadedMemories" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .loaded_memories(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "memories" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.memories(decode(input)?, context.scope()).await?)
            }),
            "memory" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.memory(decode(input)?, context.scope()).await?)
            }),
            "globalInstructions" => json_rpc(&mut args, |owner, input, context| async move {
                let _: GlobalInstructionsRead = decode(input)?;
                encode(owner.global_instructions(context.scope()).await?)
            }),
            "updateGlobalInstructions" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .update_global_instructions(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "skillCandidates" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .skill_candidates(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "fileCandidates" => json_rpc(&mut args, |owner, input, context| async move {
                owner.file_candidates(decode(input)?, context).await
            }),
            "goal" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.goal(decode(input)?).await?)
            }),
            "watchGoal" => json_rpc(&mut args, |owner, input, context| async move {
                let input: GoalRead = decode(input)?;
                let mut changes = owner.goal_changes();
                let mut store_changes = owner
                    .store
                    .subscribe_session(&input.session_id)
                    .map_err(|error| error.to_string())?;
                let mut previous = None;
                loop {
                    changes.borrow_and_update();
                    store_changes.borrow_and_update();
                    let page = owner.goal(input.clone()).await?;
                    let running = page
                        .current
                        .as_ref()
                        .is_some_and(|goal| goal.status == GoalStatus::Active || goal.pending);
                    let value = encode(page)?;
                    if previous.as_ref() != Some(&value) {
                        previous = Some(value.clone());
                        context.emit(value).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => return Err("goal_observation_cancelled".into()),
                        result = changes.changed() => result.map_err(|_| "goal_observation_closed")?,
                        result = store_changes.changed() => result.map_err(|_| "goal_observation_closed")?,
                        _ = tokio::time::sleep(std::time::Duration::from_secs(1)), if running => {},
                    }
                }
            }),
            "checklist" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.checklist(&decode(input)?).await?)
            }),
            "watchWorkerProgress" => json_rpc(&mut args, |owner, input, context| async move {
                worker_progress::watch(owner, decode(input)?, context).await
            }),
            "watchChecklist" => json_rpc(&mut args, |owner, input, context| async move {
                let input: ChecklistRead = decode(input)?;
                let mut changes = owner.checklist_changes();
                let mut revision = None;
                loop {
                    changes.borrow_and_update();
                    let page = owner.checklist(&input).await?;
                    if revision != Some(page.revision) {
                        revision = Some(page.revision);
                        context.emit(encode(page)?).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => return Err("checklist_observation_cancelled".into()),
                        result = changes.changed() => result.map_err(|_| "checklist_observation_closed")?,
                    }
                }
            }),
            "sample" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                let dispatch = context
                    .operation_scope()
                    .ok_or("agent_mutation_required")?
                    .clone();
                let deltas = Arc::new(crate::owner::sample::DeltaBuffer::default());
                let generation = owner.sample(
                    decode(input)?,
                    context.scope(),
                    operation,
                    dispatch,
                    deltas.clone(),
                );
                tokio::pin!(generation);
                let mut emit_open = true;
                loop {
                    tokio::select! {
                        result = &mut generation => {
                            let output = result?;
                            if emit_open
                                && let Some(text) = deltas.take()
                            {
                                let _ = context.emit(encode(SampleDelta { text })?).await;
                            }
                            return encode(output);
                        }
                        _ = deltas.notified(), if emit_open => {
                            if let Some(text) = deltas.take()
                                && context.emit(encode(SampleDelta { text })?).await.is_err()
                            {
                                emit_open = false;
                            }
                        }
                    }
                }
            }),
            "polishDictation" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                let dispatch = context
                    .operation_scope()
                    .ok_or("agent_mutation_required")?
                    .clone();
                encode(
                    owner
                        .polish_dictation(decode(input)?, context.scope(), operation, dispatch)
                        .await,
                )
            }),
            "predictNextMessage" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .predict_next_message(
                            decode(input)?,
                            context.scope(),
                            operation,
                            context
                                .operation_scope()
                                .ok_or("agent_mutation_required")?
                                .clone(),
                        )
                        .await?,
                )
            }),
            "markBakaRead" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(owner.mark_baka_read(decode(input)?).await?)
            }),
            "respondBakaChoice" => box_rpc(&mut args, |owner, input, context| async move {
                let input: BakaChoiceRespond = decode(input).map_err(HandlerError::from)?;
                let operation = context
                    .operation()
                    .ok_or("agent_mutation_required")
                    .map_err(HandlerError::from)?;
                owner
                    .respond_baka_choice(input, operation, context.scope(), context.caller())
                    .await
                    .map_err(HandlerError::from)?
                    .complete(&context)
                    .map_err(HandlerError::from)
            }),
            "dismissBakaChoice" => box_rpc(&mut args, |owner, input, context| async move {
                let input: BakaChoiceDismiss = decode(input).map_err(HandlerError::from)?;
                context
                    .operation()
                    .ok_or("agent_mutation_required")
                    .map_err(HandlerError::from)?;
                owner
                    .dismiss_baka_choice(input, context.scope())
                    .await
                    .map_err(HandlerError::from)?
                    .complete(&context)
                    .map_err(HandlerError::from)
            }),
            "bakaWorkItems" => json_rpc(&mut args, |owner, input, _| async move {
                let _: BakaWorkItemsRead = decode(input)?;
                encode(owner.baka_work_items().await?)
            }),
            "changeBakaWorkItem" => box_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err(HandlerError::from("baka_work_user_action_required"));
                }
                let request = context
                    .operation()
                    .ok_or("agent_mutation_required")
                    .map_err(HandlerError::from)?;
                owner
                    .change_baka_work_item(
                        decode(input).map_err(HandlerError::from)?,
                        request.operation,
                    )
                    .await
                    .map_err(HandlerError::from)?
                    .complete(&context)
                    .map_err(HandlerError::from)
            }),
            "watchBakaWorkItems" => json_rpc(&mut args, |owner, input, context| async move {
                use futures_util::{StreamExt, stream::FuturesUnordered};
                use maka_event_log::{CommitTopic, SessionSubscription};

                let _: BakaWorkItemsRead = decode(input)?;
                let mut baka = owner.baka_changes();
                let mut watches = owner.store.subscribe_topic(CommitTopic::BakaWatches);
                let mut previous = None;
                loop {
                    watches.borrow_and_update();
                    let mut sessions = owner
                        .baka_work_session_ids()
                        .await?
                        .into_iter()
                        .map(|id| owner.store.subscribe_session(&id))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|error| error.to_string())?;
                    loop {
                        baka.borrow_and_update();
                        for session in &mut sessions {
                            session.borrow_and_update();
                        }
                        let snapshot = owner.baka_work_items().await?;
                        if previous.as_ref() != Some(&snapshot) {
                            context.emit(encode(&snapshot)?).await?;
                            previous = Some(snapshot);
                        }
                        let mut changes: FuturesUnordered<_> = sessions
                            .iter_mut()
                            .map(SessionSubscription::changed)
                            .collect();
                        tokio::select! {
                            biased;
                            _ = context.scope().cancellation.cancelled() => return Err("baka_observation_cancelled".into()),
                            result = watches.changed() => {
                                result.map_err(|error| error.to_string())?;
                                break;
                            }
                            result = baka.changed() => result.map_err(|_| "baka_observation_closed")?,
                            Some(result) = changes.next() => result.map_err(|error| error.to_string())?,
                        }
                    }
                }
            }),
            "bakaOutbox" => json_rpc(&mut args, |owner, input, _context| async move {
                encode(owner.baka_outbox(&decode(input)?).await?)
            }),
            "realtimeConnections" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    crate::owner::realtime::stream::connections(&owner, decode(input)?, &context)
                        .await?,
                )
            }),
            "realtimeCall" => json_rpc(&mut args, |owner, input, context| async move {
                encode(crate::owner::realtime::stream::call(owner, decode(input)?, context).await?)
            }),
            "realtimePush" => json_rpc(&mut args, |owner, input, context| async move {
                crate::owner::realtime::stream::push(&owner, decode(input)?, &context).await?;
                Ok(Value::Null)
            }),
            "watchDesktopOverlay" => json_rpc(&mut args, |owner, input, context| async move {
                let _: DesktopOverlayRead = decode(input)?;
                let mut moves = owner.desktop_moves();
                let mut changes = owner.desktop_overlay_changes();
                let mut state = changes.borrow_and_update().clone();
                loop {
                    context.emit(encode(state)?).await?;
                    state = tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => return Err("baka_observation_cancelled".into()),
                        result = changes.changed() => {
                            result.map_err(|_| "baka_observation_closed")?;
                            changes.borrow_and_update().clone()
                        }
                        result = moves.changed() => {
                            result.map_err(|_| "baka_observation_closed")?;
                            let (seq, destination) = *moves.borrow_and_update();
                            DesktopOverlayState::Moved { seq, destination }
                        }
                    };
                }
            }),
            "watchBakaOutbox" => json_rpc(&mut args, |owner, input, context| async move {
                let input: BakaOutboxRead = decode(input)?;
                let mut changes = owner.baka_changes();
                let mut through = None;
                loop {
                    changes.borrow_and_update();
                    let page = owner.baka_outbox(&input).await?;
                    let observed = (
                        page.session_id.clone(),
                        page.active_session_id.clone(),
                        page.through,
                        page.read_through,
                        page.discovery_link.as_ref().map(|link| link.revision),
                        page.choice_resolution
                            .as_ref()
                            .map(|update| update.revision),
                        page.open_choices.len(),
                        page.call_revision,
                    );
                    if through.as_ref() != Some(&observed) {
                        through = Some(observed);
                        context.emit(encode(page)?).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => return Err("baka_observation_cancelled".into()),
                        result = changes.changed() => result.map_err(|_| "baka_observation_closed")?,
                    }
                }
            }),
            "schedules" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.schedules(decode(input)?, context.scope()).await?)
            }),
            "watchSchedules" => json_rpc(&mut args, |owner, input, context| async move {
                let mut changes = owner.schedule_changes();
                let query: ScheduleRead = decode(input)?;
                if matches!(
                    query,
                    ScheduleRead::PreviewDiscovery { .. } | ScheduleRead::PreviewSchedule { .. }
                ) {
                    return Err("scheduler_watch_unsupported".into());
                }
                let mut last_count: Option<(u32, u32, bool)> = None;
                loop {
                    changes.borrow_and_update();
                    let payload = owner.schedules(query.clone(), context.scope()).await?;
                    let should_emit = match &payload {
                        Schedules::SessionCount {
                            active,
                            paused,
                            has_error,
                            ..
                        } => {
                            let observed = (*active, *paused, *has_error);
                            if last_count == Some(observed) {
                                false
                            } else {
                                last_count = Some(observed);
                                true
                            }
                        }
                        _ => true,
                    };
                    if should_emit {
                        context.emit(encode(payload)?).await?;
                    }
                    tokio::select! {
                        biased;
                        _ = context.scope().cancellation.cancelled() => return Err("scheduler_observation_cancelled".into()),
                        result = changes.changed() => result.map_err(|_| "scheduler_observation_closed")?,
                    }
                }
            }),
            // checkpoints
            "previewHistoryCheckpoint" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .preview_history_checkpoint(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "historyCheckpointHead" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .history_checkpoint_head(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "readHistoryCheckpoint" => json_rpc(&mut args, |owner, input, context| async move {
                owner.read_history_checkpoint(decode(input)?, context).await
            }),
            "loadHistoryCheckpoint" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .load_history_checkpoint(decode(input)?, operation, context.scope())
                        .await?,
                )
            }),
            "sessionCheckpointRestoreReceipt" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    encode(
                        owner
                            .session_checkpoint_restore_receipt(decode(input)?, context)
                            .await?,
                    )
                })
            }
            "publishCheckpoint" => json_rpc(&mut args, |owner, input, context| async move {
                let operation = context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .publish_checkpoint(decode(input)?, operation, context.scope())
                        .await?,
                )
            }),
            "checkpointReceipt" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.checkpoint_receipt(decode(input)?, context).await?)
            }),
            "historyCheckpointLoadReceipt" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    encode(
                        owner
                            .history_checkpoint_load_receipt(decode(input)?, context)
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointToolImage" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    checkpoint_output(
                        owner
                            .loaded_checkpoint_tool_image(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointAttachmentImage" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    checkpoint_output(
                        owner
                            .loaded_checkpoint_attachment_image(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointSource" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    checkpoint_output(
                        owner
                            .loaded_checkpoint_source(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointHistory" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    checkpoint_output(
                        owner
                            .loaded_checkpoint_history(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointArtifacts" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    checkpoint_output(
                        owner
                            .loaded_checkpoint_artifacts(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "loadedHistoryCheckpointArtifact" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    owner
                        .loaded_checkpoint_artifact(decode(input)?, context)
                        .await
                })
            }
            "forkReceipt" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.fork_receipt(decode(input)?, context.scope()).await?)
            }),
            "context" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.context(decode(input)?, context.scope()).await?)
            }),
            // workspace
            "quickToolsConnect" => json_rpc(&mut args, |owner, input, context| async move {
                owner.quick_tools_connect(decode(input)?, context).await
            }),
            "quickToolsSync" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.quick_tools_sync(decode(input)?, context.scope())?)
            }),
            "quickToolsApplyResult" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.quick_tools_apply_result(decode(input)?, context.scope())?)
            }),
            "sessionMcp" => json_rpc(&mut args, |owner, input, context| async move {
                owner.session_mcp(decode(input)?, context).await
            }),
            "projectMcp" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.project_mcp(decode(input)?, context.scope()).await?)
            }),
            "trustProjectMcp" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .trust_project_mcp(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "declineProjectMcp" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .decline_project_mcp(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "mcpConfigurations" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_mcp_user_action_required".into());
                }
                encode(
                    owner
                        .mcp_configurations(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "manageMcpServer" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_mcp_user_action_required".into());
                }
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .manage_mcp_server(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "setProjectMcpDecision" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_mcp_user_action_required".into());
                }
                context.operation().ok_or("agent_mutation_required")?;
                encode(
                    owner
                        .set_project_mcp_decision(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "selectWorkspace" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_workspace_user_action_required".into());
                }
                encode(
                    owner
                        .select_workspace(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "directories" => json_rpc(&mut args, |owner, input, _context| async move {
                let excluded = owner.private_exclusions()?;
                encode(
                    maka_workspace_support::browse(decode(input)?, owner.home.as_deref(), excluded)
                        .await?,
                )
            }),
            "listFiles" => json_rpc(&mut args, |owner, input, context| async move {
                let result = encode(owner.list_files(decode(input)?, context.scope()).await?)?;
                maka_plugin_core::json::exact_numbers(&result)
                    .map_err(|_| "agent_files_output_unavailable")?;
                Ok(result)
            }),
            "listDirectory" => json_rpc(&mut args, |owner, input, context| async move {
                let result = encode(
                    owner
                        .list_directory(decode(input)?, context.scope())
                        .await?,
                )?;
                maka_plugin_core::json::exact_numbers(&result)
                    .map_err(|_| "agent_files_output_unavailable")?;
                Ok(result)
            }),
            "watchFiles" => json_rpc(&mut args, |owner, input, context| async move {
                owner.watch_files(decode(input)?, context).await
            }),
            "resolveRevealTarget" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .resolve_reveal_target(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "resolveFileLink" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .resolve_file_link(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "readFile" => json_rpc(&mut args, |owner, input, context| async move {
                owner.read_file(decode(input)?, context).await
            }),
            "readRemoteImage" => json_rpc(&mut args, |owner, input, context| async move {
                owner.read_remote_image(decode(input)?, context).await
            }),
            "readFileRange" => json_rpc(&mut args, |owner, input, context| async move {
                let result = encode(
                    owner
                        .read_file_range(decode(input)?, context.scope())
                        .await?,
                )?;
                maka_plugin_core::json::exact_numbers(&result)
                    .map_err(|_| "agent_files_output_unavailable")?;
                Ok(result)
            }),
            "readDocxPreview" => json_rpc(&mut args, |owner, input, context| async move {
                let result = encode(
                    owner
                        .read_docx_preview(decode(input)?, context.scope())
                        .await?,
                )?;
                maka_plugin_core::json::exact_numbers(&result)
                    .map_err(|_| "agent_files_output_unavailable")?;
                Ok(result)
            }),
            "previewSpreadsheet" => json_rpc(&mut args, |owner, input, context| async move {
                let result = encode(
                    owner
                        .preview_spreadsheet(decode(input)?, context.scope())
                        .await?,
                )?;
                maka_plugin_core::json::exact_numbers(&result)
                    .map_err(|_| "agent_files_output_unavailable")?;
                Ok(result)
            }),
            "codeDefinition" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .code_definition(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "codeReferences" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .code_references(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "codeHover" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.code_hover(decode(input)?, context.scope()).await?)
            }),
            "readPatch" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.read_patch(decode(input)?, context.scope()).await?)
            }),
            "diagnostics" => json_rpc(&mut args, |owner, input, context| async move {
                diagnostics::query(&owner, decode(input)?, &context).await
            }),
            "watchDiagnostics" => json_rpc(&mut args, |owner, input, context| async move {
                diagnostics::watch(&owner, decode(input)?, &context).await
            }),
            // git github
            "gitStatus" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.git_status(decode(input)?, context.scope()).await?)
            }),
            "gitDiff" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.git_diff(decode(input)?, context.scope()).await?)
            }),
            "gitWorkspaceDiff" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .git_workspace_diff(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "gitRevisions" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.git_revisions(decode(input)?, context.scope()).await?)
            }),
            "gitCompare" => json_rpc(&mut args, |owner, input, context| async move {
                encode(owner.git_compare(decode(input)?, context.scope()).await?)
            }),
            "gitCompareDiff" => json_rpc(&mut args, |owner, input, context| async move {
                encode(
                    owner
                        .git_compare_diff(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "githubPullRequests" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(
                    owner
                        .github_pull_requests(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "githubPullRequestDetail" => json_rpc(&mut args, |owner, input, context| async move {
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(
                    owner
                        .github_pull_request_detail(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "githubPullRequestFileDiff" => {
                json_rpc(&mut args, |owner, input, context| async move {
                    if context.scope().identity.agent().is_some() {
                        return Err("agent_github_user_action_required".into());
                    }
                    encode(
                        owner
                            .github_pull_request_file_diff(decode(input)?, context.scope())
                            .await?,
                    )
                })
            }
            "githubSubmitReview" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(
                    owner
                        .github_submit_review(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "githubReplyComment" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(
                    owner
                        .github_reply_comment(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "githubCommentPullRequest" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(
                    owner
                        .github_comment_pull_request(decode(input)?, context.scope())
                        .await?,
                )
            }),
            "saveGitHubToken" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                let key: maka_agent_api::contract::GitHubTokenKey = decode(input)?;
                let resource = context
                    .attachments()
                    .get("secret")
                    .ok_or("agent_github_token_required")?;
                if resource.bytes() == 0 {
                    return encode(maka_agent_api::contract::GitHubTokenResult::InvalidToken);
                }
                let bytes = resource
                    .read(0..resource.bytes())
                    .map_err(|_| "agent_github_token_unavailable".to_owned())?;
                let Ok(secret) = String::from_utf8(bytes) else {
                    return encode(maka_agent_api::contract::GitHubTokenResult::InvalidToken);
                };
                encode(owner.save_github_token(key, secret).await?)
            }),
            "deleteGitHubToken" => json_rpc(&mut args, |owner, input, context| async move {
                context.operation().ok_or("agent_mutation_required")?;
                if context.scope().identity.agent().is_some() {
                    return Err("agent_github_user_action_required".into());
                }
                encode(owner.delete_github_token(decode(input)?).await?)
            }),

            _ => Box::pin(std::future::ready(Err(handler_error(
                "agent_method_unavailable".into(),
            )))),
        }
    }
}

async fn execution_admission(args: &CallArgs) -> Result<(), String> {
    if args.owner.store.checkpoint_execution().is_none()
        || (args.context.operation().is_none() && args.method != "executorSetup")
    {
        return Ok(());
    }
    if args.method == "create" {
        let execution = args
            .owner
            .store
            .checkpoint_execution()
            .expect("checked above");
        if execution.grant().start.is_some() || execution.grant().handoff.is_some() {
            return Err("mutation_is_outside_execution_grant".into());
        }
        if args
            .owner
            .canonical_catalog()?
            .record(&execution.grant().binding.source.session)
            .await
            .map_err(|error| error.to_string())?
            .is_some()
        {
            return Err("mutation_is_outside_execution_grant".into());
        }
        return args
            .owner
            .require_execution(&execution.grant().binding.source.session)
            .await;
    }
    // Only single-Session mutations belong to this grant. Global and cross-Session
    // mutations require a separate authority and fail closed in this bootstrap mode.
    if !matches!(
        args.method.as_str(),
        "send"
            | "metadata"
            | "selectBackend"
            | "setCompactionPrompt"
            | "setSystemPrompt"
            | "changeSession"
            | "saveFile"
            | "snapshotPatch"
            | "uploadAttachment"
            | "markRead"
            | "editQueue"
            | "compact"
            | "continueRun"
            | "stop"
            | "respond"
            | "publishCheckpoint"
            | "prepareCheckpoint"
            | "activateCheckpoint"
    ) {
        return Err("mutation_is_outside_execution_grant".into());
    }
    let session = args
        .input
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or("execution_grant_requires_session")?;
    args.owner.require_execution(session).await
}

#[inline(never)]
fn box_rpc<Fut>(
    args: &mut Option<CallArgs>,
    make: impl FnOnce(Arc<Owner>, Value, Context) -> Fut + std::marker::Send + 'static,
) -> BoxFuture<'static, HandlerResult>
where
    Fut: Future<Output = HandlerResult> + std::marker::Send + 'static,
{
    let args = args.take().expect("RPC args consumed once");
    Box::pin(async move {
        execution_admission(&args).await.map_err(handler_error)?;
        crate::owner::box_future(|| make(args.owner, args.input, args.context)).await
    })
}
#[inline(never)]
fn handler_rpc<Fut>(
    args: &mut Option<CallArgs>,
    make: impl FnOnce(Arc<Owner>, Value, Context) -> Fut + std::marker::Send + 'static,
) -> BoxFuture<'static, HandlerResult>
where
    Fut: Future<Output = Result<HandlerValue, String>> + std::marker::Send + 'static,
{
    let args = args.take().expect("RPC args consumed once");
    Box::pin(async move {
        execution_admission(&args).await.map_err(handler_error)?;
        crate::owner::box_future(|| make(args.owner, args.input, args.context))
            .await
            .map_err(handler_error)
    })
}
#[inline(never)]
fn json_rpc<Fut>(
    args: &mut Option<CallArgs>,
    make: impl FnOnce(Arc<Owner>, Value, Context) -> Fut + std::marker::Send + 'static,
) -> BoxFuture<'static, HandlerResult>
where
    Fut: Future<Output = Result<Value, String>> + std::marker::Send + 'static,
{
    let args = args.take().expect("RPC args consumed once");
    Box::pin(async move {
        execution_admission(&args).await.map_err(handler_error)?;
        crate::owner::box_future(|| make(args.owner, args.input, args.context))
            .await
            .map(HandlerValue::Json)
            .map_err(handler_error)
    })
}

fn decode<T: DeserializeOwned>(input: Value) -> Result<T, String> {
    serde_json::from_value(input).map_err(|_| "agent_input_invalid".into())
}
fn handler_error(diagnostic: String) -> HandlerError {
    match diagnostic.as_str() {
        "agent_fork_outcome_unknown"
        | "agent_import_unknown"
        | "agent_history_checkpoint_outcome_unknown"
        | "agent_work_unknown"
        | "agent_worktree_unknown"
        | "agent_worktree_materialization_unknown"
        | "agent_worktree_initialization_unknown"
        | "agent_project_commit_unknown"
        | "agent_project_registration_unknown"
        | "agent_project_selection_unknown" => HandlerError::Unknown { diagnostic },
        _ => HandlerError::Returned { diagnostic },
    }
}
fn checkpoint_output<T: Serialize>(value: T) -> Result<Value, String> {
    let value = encode(value)?;
    maka_plugin_core::json::exact_numbers(&value)
        .map_err(|_| "agent_history_checkpoint_output_unavailable")?;
    Ok(value)
}
fn encode<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|_| "agent_output_unavailable".into())
}

impl maka_host_runtime::application::NativeOwner for Agent {
    fn activated(&self) {
        self.0.activated();
    }
    fn try_reconfigure(&self, next: &Value) -> bool {
        self.0.try_reconfigure(next)
    }
    fn retiring(&self) {
        self.0.retiring();
    }
    fn prepare_retirement(
        &self,
    ) -> Option<Box<dyn maka_host_runtime::application::NativeRetirement>> {
        self.0.prepare_retirement()
    }
    fn close(&self) -> BoxFuture<'static, Result<(), String>> {
        self.0.close()
    }
    fn cleanup_recovery(&self) -> Option<BoxFuture<'static, Result<(), String>>> {
        self.0.cleanup_recovery()
    }
}

pub(crate) async fn catalog_page_for_tool(
    owner: &Owner,
    input: &List,
    exclude_incognito: bool,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<SessionPage, String> {
    catalog::catalog_page_filtered(owner, input, exclude_incognito, stop).await
}
pub(crate) async fn history_observation_for_tool(
    owner: &Owner,
    scope: &maka_capabilities::call::Scope,
    input: SessionRead,
) -> Result<Observation, String> {
    history::observation(owner, scope, input).await
}
