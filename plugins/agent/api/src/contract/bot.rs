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

//! The Bot is a mode of this Agent: one persistent Session per installation that
//! speaks to its user only through `SendUser`. Ordinary model output stays internal.
use super::*;

/// Open this installation's Bot Session, creating it on first use.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotOpen")]
pub struct BotOpen {
    /// Deprecated wire field retained for client compatibility; ignored on Bot creation
    /// because the Bot workspace is always fixed to the user's home directory.
    #[serde(default)]
    pub workspace: Option<WorkspaceSelection>,
    #[serde(default)]
    #[schemars(length(min = 1))]
    pub title: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBotOpened")]
pub enum BotOpened {
    /// `created` is false when the existing Bot Session was returned.
    Opened {
        session_id: String,
        created: bool,
    },
    Rejected {
        reason: BotRejection,
    },
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBotRejection")]
pub enum BotRejection {
    /// The Bot mode is not enabled for this Agent.
    Disabled,
    /// The Session could not be created; see the creation reason.
    CreationRejected,
    /// No workspace was given and no Host filesystem root is available.
    NoWorkspace,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotOutboxRead")]
pub struct BotOutboxRead {
    /// Return messages with a sequence greater than this cursor, oldest first.
    #[serde(default)]
    pub after: u64,
    /// Most messages to return, at most 100. Zero reads only the head
    /// (`sessionId` and `through`).
    #[serde(default = "default_limit")]
    #[schemars(range(max = 100))]
    pub limit: u32,
    /// Read this Session's records instead of the current Bot's, so a Bot that was
    /// replaced can still be read. Reading grants nothing: only the current Bot
    /// speaks.
    #[serde(default)]
    pub session_id: Option<String>,
}
fn default_limit() -> u32 {
    100
}

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

/// One attachment delivered by the Bot inside a `SendUser` message.
/// Always owned by the Bot Session itself (zero-byte projected via `CopyArtifact`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotAttachment")]
pub struct BotAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    #[schemars(range(max = MAX_SAFE_INT))]
    pub bytes: u64,
    pub kind: maka_agent_facts::attachment::AttachmentKind,
}

/// Selection cardinality for an inline Bot decision prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBotChoiceMode")]
pub enum BotChoiceMode {
    #[default]
    Single,
    Multi,
}

/// One selectable option inside a `BotChoicePrompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceOption")]
pub struct BotChoiceOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Durable record of the user's submitted choice on a `BotChoicePrompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceResolution")]
pub struct BotChoiceResolution {
    pub selected_option_ids: Vec<String>,
    pub selected_labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub resolved_at: i64,
    /// Stable user message id enqueued for this decision (always present for both Followup and Steering).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Turn id created for this decision when delivered as a standalone Followup/new Turn;
    /// omitted when steered into an already-active Run step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Who dismissed an open Bot choice card without submitting a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBotChoiceDismissActor")]
pub enum BotChoiceDismissActor {
    Bot,
    User,
}

/// Durable record of a Bot choice card being closed without a user decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceDismissal")]
pub struct BotChoiceDismissal {
    #[schemars(range(max = MAX_SAFE_INT))]
    pub at: u64,
    pub by: BotChoiceDismissActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Non-blocking structured decision prompt attached to a Bot outbox message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoicePrompt")]
pub struct BotChoicePrompt {
    pub id: String,
    pub prompt: String,
    pub mode: BotChoiceMode,
    pub options: Vec<BotChoiceOption>,
    #[serde(default)]
    pub allow_other: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<BotChoiceResolution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<BotChoiceDismissal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = MAX_SAFE_INT))]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub revision: u64,
}

impl BotChoicePrompt {
    pub fn is_open(&self) -> bool {
        self.resolution.is_none() && self.dismissed.is_none()
    }
}

/// One message the Bot deliberately sent to its user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotMessage")]
pub struct BotMessage {
    /// Original investigation behind this publication, independent of later Bot Turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryPublication>,
    /// Monotonic position in the outbox, starting at 1.
    pub sequence: u64,
    /// The model-chosen idempotency key of the `SendUser` call.
    pub message_id: String,
    /// Position of this message within its `SendUser` call.
    pub index: u32,
    pub text: String,
    /// Optional attachments delivered alongside or instead of text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<BotAttachment>,
    /// Optional non-blocking inline choice card attached to this message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<BotChoicePrompt>,
    /// Milliseconds since the Unix epoch when the message was recorded.
    pub at: i64,
    /// The Turn whose work sent this message, so clients can show it as that
    /// Turn's reply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiscoveryPublication")]
pub struct DiscoveryPublication {
    pub record_id: String,
    pub worker_session_id: String,
    pub worker_turn_id: String,
}

/// Most recent discovery association added after a Bot message was published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotDiscoveryLink")]
pub struct BotDiscoveryLink {
    pub revision: u64,
    pub message_id: String,
    pub turn_id: Option<String>,
    pub discovery: DiscoveryPublication,
}

/// Most recent inline choice resolution written in place without advancing the unread cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceResolutionUpdate")]
pub struct BotChoiceResolutionUpdate {
    pub revision: u64,
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub choice_id: String,
    pub resolution: BotChoiceResolution,
}

/// In-place inline choice state update (refresh, resolution, or dismissal) carried on the
/// outbox head without advancing the unread cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceUpdate")]
pub struct BotChoiceUpdate {
    pub revision: u64,
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub choices: BotChoicePrompt,
}

/// Currently open Bot choice card indexed in sequence order for O(1) action-queue reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotOpenChoice")]
pub struct BotOpenChoice {
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub at: i64,
    pub choices: BotChoicePrompt,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotOutbox")]
pub struct BotOutbox {
    pub enabled: bool,
    /// The current Bot Session, whatever `sessionId` was asked for.
    pub session_id: Option<String>,
    /// Whether the Session that was read is, or once was, a Bot Session.
    pub is_bot: bool,
    /// Highest sequence recorded so far; 0 when empty.
    pub through: u64,
    /// Updates existing messages without advancing the unread cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_link: Option<BotDiscoveryLink>,
    /// Updates an existing message's inline choice resolution without advancing the unread cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_resolution: Option<BotChoiceResolutionUpdate>,
    /// Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
    /// resolutions so watch coalescing applies multiple cards losslessly without full page rescans.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choice_resolutions: Vec<BotChoiceResolutionUpdate>,
    /// Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
    /// card updates (refreshes, resolutions, and dismissals).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choice_updates: Vec<BotChoiceUpdate>,
    /// Currently open choice cards (neither resolved nor dismissed), ordered by sequence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_choices: Vec<BotOpenChoice>,
    #[schemars(length(max = 100))]
    pub messages: Vec<BotMessage>,
    /// Durable, monotonic acknowledgement of messages actually shown to the user.
    pub read_through: u64,
    /// Latest `SendUser` text, bounded for list previews. Never internal model output.
    #[schemars(length(max = 160))]
    pub preview: String,
    /// Pass as `after` to read the next page; absent when caught up.
    pub next_after: Option<u64>,
}

/// Acknowledge only the outbox sequence actually exposed in the foreground UI.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotMarkRead")]
pub struct BotMarkRead {
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
}

/// Submit the user's decision for a Bot inline choice card.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceRespond")]
pub struct BotChoiceRespond {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = MAX_SAFE_INT))]
    pub sequence: u64,
    #[schemars(length(min = 1))]
    pub choice_id: String,
    #[serde(default)]
    pub selected_option_ids: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    /// Optional CAS guard matching the card `revision` last seen by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// Atomic settlement outcome for `agent.respondBotChoice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBotChoiceRespondResult")]
pub enum BotChoiceRespondResult {
    /// Choice resolution and user decision message were committed atomically.
    Resolved {
        sequence: u64,
        choice_id: String,
        resolution: BotChoiceResolution,
        message_id: String,
        choice_resolution_revision: u64,
    },
    /// Choice was already resolved earlier; no duplicate user message was sent.
    AlreadyResolved {
        sequence: u64,
        choice_id: String,
        resolution: BotChoiceResolution,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice_resolution_revision: Option<u64>,
    },
    /// Choice was already dismissed earlier; no user message was sent.
    Dismissed {
        sequence: u64,
        choice_id: String,
        dismissed: BotChoiceDismissal,
    },
    /// Choice was updated in place after the caller rendered it; caller should refresh first.
    StaleRevision {
        sequence: u64,
        choice_id: String,
        current: BotChoicePrompt,
    },
    /// Underlying message dispatch could not be accepted; card stays unresolved for retry.
    Rejected { reason: SendRejection },
}

/// Dismiss an open Bot inline choice card without waking the Bot.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBotChoiceDismiss")]
pub struct BotChoiceDismiss {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = MAX_SAFE_INT))]
    pub sequence: u64,
    #[schemars(length(min = 1))]
    pub choice_id: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// Optional CAS guard matching the card `revision` last seen by the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// Atomic settlement outcome for `agent.dismissBotChoice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBotChoiceDismissResult")]
pub enum BotChoiceDismissResult {
    /// Choice card was dismissed in place and removed from the open queue.
    Dismissed {
        sequence: u64,
        choice_id: String,
        dismissed: BotChoiceDismissal,
        choice_update_revision: u64,
    },
    /// Choice card was already resolved or dismissed earlier.
    AlreadyResolved {
        sequence: u64,
        choice_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<BotChoiceResolution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dismissed: Option<BotChoiceDismissal>,
    },
    /// Choice was updated in place after the caller rendered it; caller should refresh first.
    StaleRevision {
        sequence: u64,
        choice_id: String,
        current: BotChoicePrompt,
    },
}
