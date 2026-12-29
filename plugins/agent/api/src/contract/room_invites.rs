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

use super::InviteMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MAX_ROOM_INVITE_USES: u32 = 1000;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentCreateRoomInvite")]
pub struct CreateRoomInvite {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub mode: InviteMode,
    #[schemars(range(min = 1, max = 1000))]
    pub max_uses: u32,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expires_at_ms: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomInviteCreated")]
pub struct RoomInviteCreated {
    pub invite_id: String,
    pub uri: String,
    pub direct_only: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRevokeRoomInvite")]
pub struct RevokeRoomInvite {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub invite_id: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomInvites")]
pub struct RoomInvites {
    pub invites: Vec<ActiveRoomInvite>,
    pub direct_only: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentActiveRoomInvite")]
pub struct ActiveRoomInvite {
    pub invite_id: String,
    pub mode: InviteMode,
    #[schemars(range(min = 1))]
    pub max_uses: u32,
    pub uses: u32,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expires_at_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPreviewRoomInvite")]
pub struct PreviewRoomInvite {
    #[schemars(length(min = 1))]
    pub uri: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomInvitePreview")]
pub struct RoomInvitePreview {
    pub title: String,
    pub host_name: String,
    pub home_root_id: String,
    pub room_id: String,
    pub mode: InviteMode,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expires_at_ms: u64,
    pub direct_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub membership_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_route_refresh: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentJoinRoom")]
pub struct JoinRoom {
    #[serde(default)]
    pub new_agent: bool,
    #[schemars(length(min = 1))]
    pub uri: String,
    #[schemars(length(min = 1))]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_display_name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentLeaveRoom")]
pub struct LeaveRoom {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[serde(default)]
    pub archive_agent: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomJoined")]
pub struct RoomJoined {
    pub session_id: String,
    pub membership_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentJoinedRoomsRead")]
pub struct JoinedRoomsRead {}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentJoinedRooms")]
pub struct JoinedRooms {
    pub rooms: Vec<JoinedRoomSummary>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentJoinedRoomSummary")]
pub struct JoinedRoomSummary {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_archive_agent: bool,
    pub activity: maka_agent_facts::room::RoomParticipantActivity,
    pub session_id: String,
    pub membership_id: String,
    pub title: String,
    pub host_name: String,
    pub home_root_id: String,
    pub room_id: String,
    pub mode: InviteMode,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_session_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPostToRoom")]
pub struct PostToRoom {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentRoomLinkKind")]
pub enum RoomLinkKind {
    Direct,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomLink")]
pub struct RoomLink {
    pub kind: RoomLinkKind,
    pub rtt_ms: u64,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomWatermark")]
pub struct RoomWatermark {
    pub through: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<RoomLink>,
}
