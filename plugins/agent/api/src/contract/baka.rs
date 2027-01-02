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

//! The Baka is a mode of this Agent: one persistent Session per installation that
//! uses a Host-owned outbox for user-facing replies. Ordinary model output stays internal.
use super::*;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesktopOverlayRead {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DesktopPlacement {
    Nearby,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DesktopAttention {
    Glance,
    Expand,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DesktopTarget {
    Message { session_id: String, sequence: u64 },
    Stage { session_id: String, sequence: u64 },
    Session { session_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DesktopPosition {
    Cursor,
    Auto,
    TopLeft,
    TopCenter,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum DesktopMove {
    Named {
        position: DesktopPosition,
    },
    Point {
        #[schemars(range(min = 0, max = 1))]
        x: f64,
        #[schemars(range(min = 0, max = 1))]
        y: f64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum DesktopOverlayState {
    Hidden,
    Moved {
        seq: u64,
        destination: DesktopMove,
    },
    Shown {
        target: DesktopTarget,
        attention: DesktopAttention,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<DesktopPlacement>,
    },
}

/// Open this installation's Baka Session, creating it on first use.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaOpen")]
pub struct BakaOpen {
    /// Deprecated wire field retained for client compatibility; ignored on Baka creation
    /// because the Baka workspace is always fixed to the user's home directory.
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
#[schemars(rename = "AgentBakaOpened")]
pub enum BakaOpened {
    /// `created` is false when the existing Baka Session was returned.
    Opened {
        session_id: String,
        created: bool,
    },
    Rejected {
        reason: BakaRejection,
    },
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBakaRejection")]
pub enum BakaRejection {
    /// The Baka mode is not enabled for this Agent.
    Disabled,
    /// The Session could not be created; see the creation reason.
    CreationRejected,
    /// No workspace was given and no Host filesystem root is available.
    NoWorkspace,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaOutboxRead")]
pub struct BakaOutboxRead {
    #[serde(default)]
    pub call_id: Option<maka_agent_facts::durable::RunId>,
    /// Return messages with a sequence greater than this cursor, oldest first.
    #[serde(default)]
    pub after: u64,
    /// Return the newest messages strictly before this sequence, ordered oldest first.
    #[serde(default)]
    pub before: Option<u64>,
    /// Return the newest messages at the tail of the outbox, ordered oldest first.
    #[serde(default)]
    pub tail: bool,
    /// Most messages to return, at most 100. Zero reads only the head
    /// (`sessionId` and `through`).
    #[serde(default = "default_limit")]
    #[schemars(range(max = 100))]
    pub limit: u32,
    /// Read this Session's records instead of the current Baka's, so a Baka that was
    /// replaced can still be read. Reading grants nothing: only the current Baka
    /// speaks.
    #[serde(default)]
    pub session_id: Option<String>,
}
fn default_limit() -> u32 {
    100
}

const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

/// One attachment delivered by the Baka inside a `SendUser` message.
/// Always owned by the Baka Session itself (zero-byte projected via `CopyArtifact`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaAttachment")]
pub struct BakaAttachment {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    #[schemars(range(max = MAX_SAFE_INT))]
    pub bytes: u64,
    pub kind: maka_agent_facts::attachment::AttachmentKind,
}

/// Selection cardinality for an inline Baka decision prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBakaChoiceMode")]
pub enum BakaChoiceMode {
    #[default]
    Single,
    Multi,
}

/// One selectable option inside a `BakaChoicePrompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoiceOption")]
pub struct BakaChoiceOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Who dismissed an open Baka choice card without submitting a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentBakaChoiceDismissActor")]
pub enum BakaChoiceDismissActor {
    Baka,
    User,
    System,
}

/// Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoiceResolution")]
pub struct BakaChoiceResolution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utterance_id: Option<maka_agent_facts::durable::FactId>,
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
    /// Present when this card was closed without a user decision (optional reason stored in `note`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_by: Option<BakaChoiceDismissActor>,
}

impl BakaChoiceResolution {
    pub fn is_dismissed(&self) -> bool {
        self.dismissed_by.is_some()
    }
}

/// Non-blocking structured decision prompt attached to a Baka outbox message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoicePrompt")]
pub struct BakaChoicePrompt {
    pub id: String,
    pub prompt: String,
    pub mode: BakaChoiceMode,
    pub options: Vec<BakaChoiceOption>,
    #[serde(default)]
    pub allow_other: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<BakaChoiceResolution>,
}

impl BakaChoicePrompt {
    pub fn is_open(&self) -> bool {
        self.resolution.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaHandoff")]
pub struct BakaHandoff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub root_id: Option<String>,
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaWorkerResult")]
pub struct BakaWorkerResult {
    pub root_id: String,
    pub session_id: String,
    pub run_id: maka_agent_facts::durable::RunId,
    pub title: String,
    pub dispatch_id: String,
    pub row: maka_agent_facts::history::HistoryRowAddress,
    pub through: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaMessage")]
pub struct BakaMessage {
    /// Identifies the worker run when the Host posted its answer directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_result: Option<BakaWorkerResult>,
    /// Original investigation behind this publication, independent of later Baka Turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryPublication>,
    /// Monotonic position in the outbox, starting at 1.
    pub sequence: u64,
    /// Idempotency key chosen by SendUser or assigned by the Host for a worker result.
    pub message_id: String,
    /// Position within the publication. A worker result always has index zero.
    pub index: u32,
    pub text: String,
    /// Optional attachments delivered alongside or instead of text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<BakaAttachment>,
    /// Optional non-blocking inline choice card attached to this message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<BakaChoicePrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<BakaHandoff>,
    /// Milliseconds since the Unix epoch when the message was recorded.
    pub at: i64,
    /// Originating Baka Turn, including for a worker result delivered during a later Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    /// Optional user message ID in this Baka session that this message explicitly replies to.
    /// Host-validated at publish time; omitted for ordinary adjacent Q&A.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiscoveryPublication")]
pub struct DiscoveryPublication {
    pub record_id: String,
    pub worker_session_id: String,
    pub worker_turn_id: String,
}

/// Most recent discovery association added after a Baka message was published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaDiscoveryLink")]
pub struct BakaDiscoveryLink {
    pub revision: u64,
    pub message_id: String,
    pub turn_id: Option<String>,
    pub discovery: DiscoveryPublication,
}

/// Most recent inline choice resolution written in place without advancing the unread cursor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoiceResolutionUpdate")]
pub struct BakaChoiceResolutionUpdate {
    pub revision: u64,
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub choice_id: String,
    pub resolution: BakaChoiceResolution,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaOutbox")]
pub struct BakaOutbox {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<maka_agent_facts::durable::CallSummary>,
    #[serde(default)]
    pub call_revision: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub utterances: Vec<maka_agent_facts::durable::CallUtterance>,
    pub enabled: bool,
    /// The registered Baka Session, including while archived or awaiting replacement.
    pub session_id: Option<String>,
    /// On the unscoped outbox, the Session that openBaka would reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_session_id: Option<String>,
    /// Whether the Session that was read is, or once was, a Baka Session.
    pub is_baka: bool,
    /// Highest sequence recorded so far; 0 when empty.
    pub through: u64,
    /// Updates existing messages without advancing the unread cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_link: Option<BakaDiscoveryLink>,
    /// Updates an existing message's inline choice resolution without advancing the unread cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_resolution: Option<BakaChoiceResolutionUpdate>,
    /// Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
    /// resolutions (including dismissals) so watch coalescing applies multiple cards losslessly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choice_resolutions: Vec<BakaChoiceResolutionUpdate>,
    /// Currently open choice cards (unresolved), ordered by sequence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_choices: Vec<BakaOpenChoice>,
    #[schemars(length(max = 100))]
    pub messages: Vec<BakaMessage>,
    /// Durable, monotonic acknowledgement of messages actually shown to the user.
    pub read_through: u64,
    /// Earliest unread direct answer across all pages, including outside this window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_unread_worker_sequence: Option<u64>,
    /// Latest `SendUser` text, bounded for list previews. Never internal model output.
    #[schemars(length(max = 160))]
    pub preview: String,
    /// Pass as `after` to read the next page; absent when caught up.
    pub next_after: Option<u64>,
    /// Pass as `before` to read an older page; absent once the start of the outbox is reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<u64>,
}

/// Acknowledge only the outbox sequence actually exposed in the foreground UI.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaMarkRead")]
pub struct BakaMarkRead {
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
}

/// Submit the user's decision for a Baka inline choice card.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoiceRespond")]
pub struct BakaChoiceRespond {
    #[serde(default)]
    pub utterance_id: Option<maka_agent_facts::durable::FactId>,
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
}

/// Atomic settlement outcome for `agent.respondBakaChoice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBakaChoiceRespondResult")]
pub enum BakaChoiceRespondResult {
    /// Choice resolution and user decision message were committed atomically.
    Resolved {
        sequence: u64,
        choice_id: String,
        resolution: BakaChoiceResolution,
        message_id: String,
        choice_resolution_revision: u64,
    },
    /// Choice was already resolved earlier; no duplicate user message was sent.
    AlreadyResolved {
        sequence: u64,
        choice_id: String,
        resolution: BakaChoiceResolution,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice_resolution_revision: Option<u64>,
    },
    /// Underlying message dispatch could not be accepted; card stays unresolved for retry.
    Rejected { reason: SendRejection },
}

/// Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaOpenChoice")]
pub struct BakaOpenChoice {
    pub sequence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub at: i64,
    pub choices: BakaChoicePrompt,
}

/// Close an open Baka choice card on behalf of the user without waking the Baka.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaChoiceDismiss")]
pub struct BakaChoiceDismiss {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = MAX_SAFE_INT))]
    pub sequence: u64,
    #[schemars(length(min = 1))]
    pub choice_id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Atomic settlement outcome for `agent.dismissBakaChoice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBakaChoiceDismissResult")]
pub enum BakaChoiceDismissResult {
    /// Choice card was dismissed and removed from open_choices.
    Dismissed {
        sequence: u64,
        choice_id: String,
        resolution: BakaChoiceResolution,
        choice_resolution_revision: u64,
    },
    /// Choice card was already resolved or dismissed earlier.
    AlreadyResolved {
        sequence: u64,
        choice_id: String,
        resolution: BakaChoiceResolution,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice_resolution_revision: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentWorkMode")]
pub enum WorkMode {
    #[default]
    Delegated,
    Direct,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentWorkBucket")]
pub enum WorkBucket {
    NeedsYou,
    InProgress,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentWorkItemOverride")]
pub enum WorkItemOverride {
    Proposed,
    Blocked,
}

#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkMemberRef")]
pub struct WorkMemberRef {
    pub root_id: String,
    pub session_id: String,
}

impl WorkMemberRef {
    pub fn qualified_id(&self) -> String {
        format!("maka://root/{}/session/{}", self.root_id, self.session_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkMember")]
pub struct WorkMember {
    pub root_id: String,
    pub session_id: String,
    pub title: String,
    pub adopted: bool,
    pub archived: bool,
    pub working: bool,
    pub waiting: bool,
    pub failed: bool,
    pub preview: Option<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkItem")]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    pub mode: WorkMode,
    pub bucket: WorkBucket,
    pub status_override: Option<WorkItemOverride>,
    pub members: Vec<WorkMember>,
    pub open_choices: Vec<BakaOpenChoice>,
    pub muted_needs_you: bool,
    pub updated_at: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaWorkItemsRead")]
pub struct BakaWorkItemsRead {}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaWorkItems")]
pub struct BakaWorkItems {
    pub session_id: Option<String>,
    pub items: Vec<WorkItem>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentBakaWorkChange")]
pub enum BakaWorkChange {
    Adopt {
        #[serde(default)]
        root_id: Option<String>,
        session_id: String,
        #[serde(default)]
        mode: WorkMode,
    },
    Detach {
        #[serde(default)]
        root_id: Option<String>,
        session_id: String,
    },
    DetachItem {
        id: String,
    },
    SetMode {
        id: String,
        mode: WorkMode,
    },
    MuteNeedsYou {
        id: String,
        muted: bool,
    },
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentBakaWorkChanged")]
pub struct BakaWorkChanged {
    pub id: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeConnections {
    pub backend: maka_agent_facts::duplex::RealtimeProtocol,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeConnection {
    pub connection_id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RealtimeCallMode {
    #[default]
    Realtime,
    Cascade,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeStart {
    #[serde(default)]
    pub mode: RealtimeCallMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<maka_agent_facts::duplex::RealtimeProtocol>,
    pub connection_id: Option<String>,
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    pub screen: bool,
    pub test: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub struct RealtimePush {
    pub id: uuid::Uuid,
    pub command: RealtimeCommand,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RealtimeCommand {
    Media {
        audio: String,
        jpeg: Option<String>,
        force_listen: bool,
    },
    Playout {
        report: maka_agent_facts::duplex::Playout,
    },
    UserEndpoint {
        through_ms: u64,
    },
    #[serde(rename_all = "camelCase")]
    UserSpeechStarted {
        turn_id: u64,
    },
    #[serde(rename_all = "camelCase")]
    UserSpeechAudio {
        turn_id: u64,
        audio: String,
    },
    #[serde(rename_all = "camelCase")]
    UserSpeechFailed {
        turn_id: u64,
        reason: String,
    },
    #[serde(rename_all = "camelCase")]
    UserUtterance {
        text: String,
        start_ms: u64,
    },
    CancelSpeech,
    Text {
        text: String,
    },
    Interrupt,
    StopActions,
    Hangup,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum RealtimeUpdate {
    #[serde(rename_all = "camelCase")]
    Ready {
        id: uuid::Uuid,
        #[serde(default)]
        sidecar_user_transcript: bool,
        #[serde(default)]
        user_text: bool,
    },
    Audio {
        data: String,
        output: maka_agent_facts::duplex::Output,
    },
    SpeakClause {
        id: String,
        output: maka_agent_facts::duplex::Output,
        text: String,
    },
    StopAudio,
    FcDecision {
        unit: u64,
        state: maka_agent_facts::duplex::FcTurnState,
    },
    AwaitPlayout {
        id: String,
        output: maka_agent_facts::duplex::Output,
    },
    Caption {
        text: String,
        thinking: bool,
    },
    Closed,
}
