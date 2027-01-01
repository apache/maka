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

use crate::{durable::ExecutionIdentity, input::MessageInput};
use maka_room_runtime::{Principal, RoomLayout};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ROOM_AVATAR_ID_PREFIX: &str = "room_avatar_";

pub fn is_valid_room_avatar_id(id: &str) -> bool {
    id.strip_prefix(ROOM_AVATAR_ID_PREFIX).is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

pub fn room_avatar_id(encoded_bytes: &[u8]) -> String {
    format!(
        "{ROOM_AVATAR_ID_PREFIX}{}",
        hex::encode(Sha256::digest(encoded_bytes))
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomAuthor")]
pub enum RoomAuthor {
    Human,
    Session {
        execution: ExecutionIdentity,
    },
    Remote {
        root_id: String,
        session_id: String,
    },
    RemoteHuman {
        root_id: String,
    },
    GuestHuman {
        membership_id: String,
        display_name: String,
    },
    GuestAgent {
        membership_id: String,
        display_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_name: Option<String>,
    },
    Scheduled,
}

impl std::fmt::Display for RoomAuthor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Human => f.write_str("Human"),
            Self::Session { execution } => f.write_str(&execution.session_id),
            Self::Remote {
                root_id,
                session_id,
            } => write!(f, "{root_id}/{session_id}"),
            Self::RemoteHuman { root_id } => write!(f, "Human on Root {root_id}"),
            Self::GuestHuman {
                membership_id,
                display_name,
            } => write!(f, "Guest human {display_name:?} ({membership_id})"),
            Self::GuestAgent {
                membership_id,
                display_name,
                owner_name,
            } => match distinct_guest_owner(display_name, owner_name.as_deref()) {
                Some(owner) => write!(
                    f,
                    "Guest agent {display_name:?} · {owner} ({membership_id})"
                ),
                None => write!(f, "Guest agent {display_name:?} ({membership_id})"),
            },
            Self::Scheduled => f.write_str("Scheduled"),
        }
    }
}

pub fn distinct_guest_owner<'a>(title: &str, owner_name: Option<&'a str>) -> Option<&'a str> {
    let owner = owner_name?.trim();
    if owner.is_empty() {
        return None;
    }
    let title = title.trim();
    if !title.is_empty() && owner.to_lowercase() == title.to_lowercase() {
        return None;
    }
    Some(owner)
}

pub fn format_guest_agent_label(title: &str, owner_name: Option<&str>) -> String {
    let trimmed = title.trim();
    match distinct_guest_owner(trimmed, owner_name) {
        Some(owner) if !trimmed.is_empty() => format!("{trimmed} · {owner}"),
        Some(owner) => owner.to_owned(),
        None => title.to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomActor")]
pub enum RoomActor {
    Human,
    Session { session_id: String },
    GuestHuman { membership_id: String },
    GuestAgent { membership_id: String },
}

impl RoomActor {
    pub fn storage_key(&self) -> String {
        match self {
            Self::Human => "human".to_owned(),
            Self::Session { session_id } => format!("session:{session_id}"),
            Self::GuestHuman { membership_id } => format!("guest_human:{membership_id}"),
            Self::GuestAgent { membership_id } => format!("guest_agent:{membership_id}"),
        }
    }

    pub fn from_storage_key(key: &str) -> Result<Self, &'static str> {
        if key == "human" {
            return Ok(Self::Human);
        }
        match key.split_once(':') {
            Some(("session", session_id)) => Ok(Self::Session {
                session_id: session_id.to_owned(),
            }),
            Some(("guest_human", membership_id)) => Ok(Self::GuestHuman {
                membership_id: membership_id.to_owned(),
            }),
            Some(("guest_agent", membership_id)) => Ok(Self::GuestAgent {
                membership_id: membership_id.to_owned(),
            }),
            _ => Err("Invalid Room reaction actor"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RoomDelivery {
    Accepted {
        session_id: String,
        message_id: String,
    },
    Rejected {
        session_id: String,
        reason: String,
    },
    RemotePending {
        root_id: String,
        session_id: String,
        op_id: uuid::Uuid,
    },
}

impl RoomDelivery {
    pub fn session_id(&self) -> &str {
        match self {
            Self::Accepted { session_id, .. }
            | Self::Rejected { session_id, .. }
            | Self::RemotePending { session_id, .. } => session_id,
        }
    }
}

/// Derived execution outcome for a Room mention delivery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomDeliveryState")]
pub enum RoomDeliveryState {
    Queued {
        session_id: String,
        message_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stoppable: bool,
    },
    Working {
        session_id: String,
        message_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stoppable: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopping: bool,
    },
    Waiting {
        session_id: String,
        message_id: String,
        pending_count: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stoppable: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stopping: bool,
    },
    Replied {
        session_id: String,
        message_id: String,
        reply_message_id: String,
    },
    /// The mentioned Agent acknowledged the message with a Room reaction and finished without a prose reply.
    Reacted {
        session_id: String,
        message_id: String,
        emoji: String,
    },
    /// The mentioned Agent finished its run without posting a reply or reaction in the Room.
    Silent {
        session_id: String,
        message_id: String,
    },
    Failed {
        session_id: String,
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Stopped {
        session_id: String,
        message_id: String,
    },
    Rejected {
        session_id: String,
        reason: String,
    },
}

impl RoomDeliveryState {
    pub fn session_id(&self) -> &str {
        match self {
            Self::Queued { session_id, .. }
            | Self::Working { session_id, .. }
            | Self::Waiting { session_id, .. }
            | Self::Replied { session_id, .. }
            | Self::Reacted { session_id, .. }
            | Self::Silent { session_id, .. }
            | Self::Failed { session_id, .. }
            | Self::Stopped { session_id, .. }
            | Self::Rejected { session_id, .. } => session_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomReaction")]
pub struct RoomReaction {
    pub emoji: String,
    pub actors: Vec<RoomActor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentRoomParticipantActivity")]
pub enum RoomParticipantActivity {
    Idle,
    Working,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomSharedRoom")]
pub struct RoomSharedRoom {
    pub session_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomMember")]
pub struct RoomMember {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_name: Option<String>,
    pub session_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_rooms: Vec<RoomSharedRoom>,
    pub workspace_path: String,
    pub activity: RoomParticipantActivity,
    #[serde(default)]
    pub pending_interactions: u32,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub unavailable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_id: Option<String>,
    /// Set on a check of a scheduled plan. All checks of one plan share one place in the roster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<RoomMemberPlan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomMemberPlan")]
pub struct RoomMemberPlan {
    pub id: String,
    pub checked_at: u64,
}

impl RoomMember {
    pub fn projected(session_id: String, title: String, added_at: Option<u64>) -> Self {
        Self {
            session_id,
            title,
            owner_name: None,
            added_at,
            root_id: None,
            root_name: None,
            role_name: None,
            role_slug: None,
            backend_label: None,
            shared_rooms: Vec::new(),
            workspace_path: String::new(),
            activity: RoomParticipantActivity::Idle,
            pending_interactions: 0,
            archived: false,
            unavailable: false,
            avatar_id: None,
            plan: None,
        }
    }

    pub fn with_owner_name(mut self, owner_name: Option<String>) -> Self {
        self.owner_name = owner_name.and_then(|name| {
            let trimmed = name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        self
    }

    pub fn with_avatar_id(mut self, avatar_id: Option<String>) -> Self {
        self.avatar_id = avatar_id.filter(|id| is_valid_room_avatar_id(id));
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPublishedRoomEvidence")]
pub struct PublishedEvidence {
    pub uri: String,
    pub name: String,
    pub digest: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomMessage {
    pub id: String,
    pub sequence: u64,
    pub at: u64,
    pub author: RoomAuthor,
    pub content: MessageInput,
    pub reply_to: Option<String>,
    pub mentions: Vec<String>,
    pub deliveries: Vec<RoomDelivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published_evidence: Vec<PublishedEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<RoomReaction>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivery_states: Vec<RoomDeliveryState>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RoomPosition {
    Start,
    #[default]
    Tail,
    Before {
        message_id: String,
    },
    After {
        message_id: String,
    },
    Message {
        message_id: String,
    },
    Around {
        message_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomPage {
    pub items: Vec<RoomMessage>,
    pub through: u64,
    pub before: Option<String>,
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<RoomMember>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomState {
    pub session_id: String,
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_responder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_avatar_id: Option<String>,
    #[serde(default)]
    pub muted: bool,
    pub members: Vec<RoomMember>,
    pub pinned: Vec<RoomMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<maka_room_runtime::RoomLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSearchMatch {
    pub message: RoomMessage,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomSearchPage {
    pub items: Vec<RoomSearchMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before_sequence: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActorProfile {
    pub principal: Principal,
    pub name: String,
    pub avatar_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoomCore {
    pub layout: RoomLayout,
    pub actors: Vec<ActorProfile>,
}
