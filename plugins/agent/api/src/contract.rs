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

mod mcp_management;
use HistoryRowAddress as RowPosition;
use maka_agent_ports::session::history::Cursor;
use maka_agent_ports::session::history::Role;
pub use maka_agent_ports::session::history::{HistoryOrder, HistoryRowAddress, HistoryView};
use maka_plugin_core::contract::{
    Contract, Interface, Method, MethodMode, ResourceType, Transport,
};
pub use mcp_management::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod mcp;
pub use mcp::*;
mod context;
pub use context::*;
mod files;
pub use files::*;
mod checkpoints;
pub use checkpoints::*;
mod fork;
pub use fork::*;
mod git;
pub use git::*;
mod github;
pub use github::*;
mod symbols;
pub use symbols::*;
mod goal;
mod imports;
pub use goal::*;
mod todo;
pub use todo::*;
mod predictions;
pub use predictions::*;
mod sample;
pub use sample::*;
mod scheduler;
pub use scheduler::*;
mod baka;
pub use baka::*;
mod quick_tools;
pub use quick_tools::*;
mod recall;
pub use imports::*;
pub use recall::*;
mod projects;
pub use projects::*;
mod session_groups;
pub use session_groups::*;
mod execution;
pub use execution::*;
mod compaction;
pub use compaction::*;
mod request_context;
pub use request_context::*;
mod system_prompt;
pub use system_prompt::*;
mod room_invites;
pub use room_invites::*;
mod session_tools;
pub use session_tools::*;

mod interaction;
pub use interaction::*;
mod permissions;
pub use maka_agent_facts::configuration::ModelSelection;
pub use maka_agent_facts::message::WithdrawalResult;
pub use maka_sandbox::workspace::HostCapabilities;
pub use permissions::*;
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentConfiguration")]
pub struct Configuration {
    /// Explicitly trusted MCP servers. Catalogs are captured on Agent activation.
    #[serde(default)]
    pub mcp_servers: Vec<maka_agent_facts::configuration::mcp::ServerConfiguration>,
    /// Deployment locale fallback; saved Root preference takes precedence.
    #[serde(default)]
    pub locale: String,
    /// Defer optional tool schemas until the model discovers them. This affects
    /// presentation only; every call still uses its current authorized binding.
    #[serde(default)]
    pub tool_discovery: bool,
    /// Permit creation of Host-owned Git worktrees from published directories.
    #[serde(default)]
    pub isolated_workspaces: bool,
    /// Select Maka's assistant policy and workspace guidance explicitly.
    #[serde(default)]
    pub assistant: Option<AssistantConfiguration>,
    /// Enable model proposals and approved scheduled work for this Agent.
    #[serde(default)]
    pub scheduled_tasks: bool,
    /// Enable explicitly approved Goal continuation.
    #[serde(default)]
    pub goals: bool,
    /// Enable the session-scoped, model-maintained checklist.
    #[serde(default)]
    pub todo: bool,
    /// Enable the Baka mode: one persistent Session that reaches its user only
    /// through `SendUser`, with a Host-owned outbox.
    #[serde(default)]
    pub baka: bool,
    /// Generate a bounded auxiliary title for automatically named conversations.
    #[serde(default)]
    pub automatic_titles: bool,
    /// Explicit access to this Agent’s earlier conversations for model tools.
    #[serde(default)]
    pub recall: bool,
    /// Explicit service backends; discovery does not authorize execution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub executors: Vec<crate::executor::ServiceExecutor>,
    #[serde(default)]
    pub external: Option<crate::executor::ExternalConfiguration>,
    /// Explicit Library import for immutable skill input preparation and metadata.
    /// This does not select model tools or confer a service grant.
    #[serde(default)]
    #[schemars(length(min = 1))]
    pub skill_library: Option<String>,
    /// Initial policy within the selected workspace capability.
    pub permissions: WorkspacePermissions,
    /// Explicit read-only roots for user-selected conversation sources.
    #[serde(default)]
    pub import_roots: Vec<maka_host_runtime::DirectoryRootSpec>,
    /// Explicitly selected, frozen application service tools, alongside configured native tools.
    pub tools: Vec<ServiceTool>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAssistantConfiguration")]
pub struct AssistantConfiguration {
    /// Select this home for global instructions and explicit AGENTS.md editing.
    #[serde(default)]
    #[schemars(length(min = 1))]
    pub home: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentServiceTool")]
pub struct ServiceTool {
    /// Allow this selected service inside Code Mode. Binding and permission
    /// checks are identical to a direct call; omitted keeps direct-only behavior.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nestable: bool,
    /// Explicit input projection. Skill tools receive the actual Agent tool names,
    /// outside model-controlled arguments; this is compatibility data, not authority.
    #[serde(default)]
    pub input: ToolInput,
    /// Explicit versioned renderer key, frozen with the call; never inferred from its name.
    #[serde(default)]
    #[schemars(length(min = 1))]
    pub presentation: Option<String>,
    /// Display only; the selected name, contract and binding still identify execution.
    #[serde(default)]
    pub title: Option<maka_agent_facts::display::Text>,
    /// Explicit model projection; JSON data never implicitly grants image access.
    pub result: ToolResult,
    /// Additional user consent for this exact call; service grants remain independent.
    pub confirmation: ToolConfirmation,
    #[schemars(length(min = 1))]
    pub name: String,
    #[schemars(length(min = 1))]
    pub description: String,
    pub target: maka_plugin_core::contract::ServiceTarget,
    #[schemars(length(min = 1))]
    pub method: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentToolInput")]
pub enum ToolInput {
    #[default]
    Json,
    Skill,
    Web,
    /// Display-only command title; recorded in history, not forwarded to the process service.
    Shell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentToolResult")]
pub enum ToolResult {
    Json,
    /// A subscription that streams image data and can return JSON at completion.
    Image,
    /// Session-owned Computer output, retained with its original receipt.
    Computer,
}

/// Bounded image bytes from a selected subscription. Complete is a producer
/// return value, never an emitted item or an executor-cleanup acknowledgement.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentToolImageFrame")]
pub enum ImageFrame {
    Chunk {
        #[schemars(regex(pattern = "^image/(png|jpeg|gif|webp)$"))]
        mime_type: String,
        #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
        total_bytes: usize,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        offset: usize,
        #[schemars(length(min = 1, max = 43692))]
        data: String,
    },
    Complete {
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<maka_agent_facts::tool_output::ImageDetail>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentToolConfirmation")]
pub enum ToolConfirmation {
    Required,
    Preapproved,
}
pub fn configuration_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(Configuration)).expect("configuration schema")
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentList")]
pub struct List {
    /// Omission includes both Agent conversations and Rooms.
    pub kind: Option<SessionKind>,
    pub filter: SessionFilter,
    /// Include archived conversations alongside active ones.
    #[serde(default)]
    pub include_archived: bool,
    /// Only conversations without a parent and explicitly pinned ones; omitted queries still include all children.
    #[serde(default)]
    pub roots_only: bool,
    /// Leave out conversations a schedule started. Its run history lists them.
    #[serde(default)]
    pub exclude_scheduled: bool,
    pub position: SessionPosition,
    #[serde(default)]
    pub scope: SessionListScope,
    /// Literal, case-sensitive title substring; an empty query matches all titles.
    #[serde(default)]
    pub title_query: String,
}
#[derive(Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentSessionListScope")]
pub enum SessionListScope {
    #[default]
    All,
    Project {
        project_id: uuid::Uuid,
    },
    /// Direct children of an owned session, across workspaces.
    Children {
        #[schemars(length(min = 1))]
        session_id: String,
    },
    /// Resolve the exact workspace from an owned session, never a caller path.
    Workspace {
        #[schemars(length(min = 1))]
        session_id: String,
    },
    /// Side questions asked beside an owned session. Every other scope leaves
    /// out side questions whose parent conversation still exists, except while
    /// one waits for the user.
    SideQuestions {
        #[schemars(length(min = 1))]
        session_id: String,
    },
    /// Active conversations assigned to any custom session group.
    Grouped,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSessionFilter")]
pub enum SessionFilter {
    All,
    Archived,
    NeedsYou,
    Active,
    ActiveOrUnread,
}
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentSessionPosition")]
pub enum SessionPosition {
    Start,
    At {
        #[schemars(length(min = 1))]
        cursor: String,
    },
    After {
        #[serde(default)]
        revision: Option<String>,
        #[schemars(length(min = 1))]
        cursor: String,
    },
    Before {
        #[serde(default)]
        revision: Option<String>,
        #[schemars(length(min = 1))]
        cursor: String,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionMetadataRead")]
pub struct SessionMetadataRead {
    pub session_ids: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentSessionMetadataItem")]
pub struct SessionMetadataItem {
    pub id: String,
    pub kind: SessionKind,
    pub title: String,
    pub workspace_path: Option<String>,
    pub parent_session_id: Option<String>,
    pub ancestor_ids: Vec<String>,
    pub archived: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentSessionMetadataPage")]
pub struct SessionMetadataPage {
    pub sessions: Vec<SessionMetadataItem>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSessionKind")]
pub enum SessionKind {
    #[default]
    Agent,
    Room,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentHomeRoomRef")]
pub enum HomeRoomRef {
    Local { room_session_id: String },
    Joined { membership_id: String },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentCreate")]
pub struct Create {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_room: Option<HomeRoomRef>,
    #[serde(default)]
    pub guest_agent: bool,
    #[serde(default = "HostCapabilities::all")]
    pub host_capabilities: HostCapabilities,
    /// Immutable memory privacy boundary; descendants inherit it.
    #[serde(default)]
    pub incognito: bool,
    #[serde(default)]
    pub kind: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baka_work_mode: Option<WorkMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<maka_room_runtime::RoomLayout>,
    /// Apply a file-driven Agent Role by slug at creation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<crate::role::RoleSlug>,
    /// Optional explicit location disambiguating project vs user role with the same slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_location: Option<crate::role::RoleLocation>,
    /// Initial next-turn preference; admission resolves it again.
    pub backend: Option<BackendPreference>,
    /// Treat title as a placeholder for one title derived from the first user message.
    #[serde(default)]
    pub automatic_title: bool,
    /// Immutable narrowing of this Agent's installed tools. None uses the installation;
    /// an empty list permits no model tools. External executors cannot enforce this.
    #[serde(default)]
    #[schemars(extend("uniqueItems" = true))]
    pub tools: Option<Vec<String>>,
    /// Optional conversation-specific instructions appended after workspace and role rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// A concise, specific task name people can recognize in navigation; avoid generic worker numbers.
    #[schemars(length(min = 1))]
    pub title: String,
    pub labels: Vec<String>,
    pub workspace: WorkspaceSelection,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentWorkspaceSelection")]
pub enum WorkspaceSelection {
    /// A Git worktree of the directory at `path`, managed by the Host.
    IsolatedGit {
        #[schemars(length(min = 1))]
        path: String,
    },
    /// A registered Project at one of its locations.
    Project {
        project_id: uuid::Uuid,
        #[schemars(length(min = 1))]
        path: String,
    },
    /// The directory at `path`: absolute, `~` standing for the home directory,
    /// outside Maka's private state.
    Directory {
        #[schemars(length(min = 1))]
        path: String,
    },
    Session {
        #[schemars(length(min = 1))]
        session_id: String,
    },
}

/// Read-only completion context before or after a conversation is created.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentCompletionTarget")]
pub enum CompletionTarget {
    Session {
        #[schemars(length(min = 1))]
        session_id: String,
    },
    Draft {
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<WorkspaceSelection>")]
        workspace: Option<WorkspaceSelection>,
    },
}
/// A directory on the Host: an absolute path, `~` standing for the home
/// directory, outside Maka's private state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDirectoryPath")]
pub struct DirectoryPath {
    #[schemars(length(min = 1))]
    pub path: String,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentDirectories")]
pub enum Directories {
    Roots,
    /// The directories inside `path`, a page at a time; `after` is the last
    /// name of the previous page.
    Children {
        #[schemars(length(min = 1))]
        path: String,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
        after: Option<String>,
    },
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDirectory")]
pub struct Directory {
    pub name: String,
    pub path: String,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentDirectoryPage")]
pub enum DirectoryPage {
    Roots {
        roots: Vec<Directory>,
    },
    Children {
        directory: Directory,
        #[schemars(length(max = 32))]
        children: Vec<Directory>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
        after: Option<String>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkspace")]
pub struct Workspace {
    /// Native owner allocation; never accepted from a caller as workspace authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Box<maka_fs_tools::worktree::Binding>>,
    /// Optional membership in this Agent's canonical Project catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<uuid::Uuid>,
    #[schemars(length(min = 1))]
    pub path: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentMetadata")]
pub struct Metadata {
    #[serde(default)]
    pub host_capabilities: Option<HostCapabilities>,
    #[serde(default)]
    pub move_to_conversations: bool,
    /// Omission preserves the conversation's position in the catalog.
    #[serde(default)]
    pub pinned: Option<bool>,
    /// Omission leaves the permission boundary and its approvals unchanged.
    #[serde(default)]
    pub permissions: Option<PermissionChange>,
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
    #[schemars(length(min = 1))]
    pub title: String,
    pub labels: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentChangeSession")]
pub struct ChangeSession {
    #[serde(default)]
    pub confirmed_member_ids: Vec<String>,
    pub session_id: String,
    pub expected_revision: u64,
    pub action: SessionAction,
}
#[derive(Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSessionAction")]
pub enum SessionAction {
    Archive,
    Restore,
    Remove,
    RemoveKeepMembers,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentChangeSessionWorkspace")]
pub struct ChangeSessionWorkspace {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
    #[schemars(length(min = 1))]
    pub path: String,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentSessionWorkspaceChanged")]
pub enum SessionWorkspaceChanged {
    Changed,
    RevisionConflict { expected: u64, actual: u64 },
    Rejected { reason: Rejection },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentSessionChanged")]
pub enum SessionChanged {
    Changed {
        session: Box<Session>,
    },
    Removed {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
    RevisionConflict {
        expected: u64,
        actual: u64,
    },
    Rejected {
        reason: Rejection,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentGlobalInstructionSource")]
pub enum GlobalInstructionSource {
    Maka,
    Agents,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentGlobalInstructionsView")]
pub enum GlobalInstructionsView {
    Available {
        source: GlobalInstructionSource,
        path: String,
        revision: String,
        content: String,
        exists: bool,
    },
    Unavailable,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentGlobalInstructionsRead")]
pub struct GlobalInstructionsRead {}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentGlobalInstructionsUpdate")]
pub struct GlobalInstructionsUpdate {
    pub source: GlobalInstructionSource,
    pub revision: String,
    pub content: String,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentGlobalInstructionsUpdated")]
pub enum GlobalInstructionsUpdated {
    Saved,
    Changed,
    Unavailable,
}

/// Read-only suggestions resolved against the selected completion context.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSkillCandidatesRead")]
pub struct SkillCandidatesRead {
    pub target: CompletionTarget,
    pub backend: BackendPreference,
    pub query: String,
}
#[derive(Serialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentSkillCandidates")]
pub struct SkillCandidates {
    pub revision: Option<String>,
    pub skills: Vec<SkillCandidate>,
}
#[derive(Serialize, JsonSchema)]
#[schemars(rename = "AgentSkillCandidate")]
pub struct SkillCandidate {
    pub reference: String,
    pub name: String,
    pub description: String,
    pub invocation: String,
}
pub use maka_agent_facts::executor::BackendPreference;
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentModelChoice")]
pub struct ModelChoice {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    /// Provider preset behind this connection, independent of its editable display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_tiers: Vec<maka_agent_facts::configuration::ModelServiceTier>,
    pub selection: BackendPreference,
    /// Previously published selections, including their implied thinking level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<BackendPreference>,
    pub source_name: String,
    pub label: String,
    pub thinking_levels: Vec<String>,
    pub default_thinking_level: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentModelsCursor")]
pub struct ModelsCursor {
    pub query: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 2048))]
    pub limit: Option<u32>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentModelsRead")]
pub enum ModelsRead {
    Start {
        #[serde(default)]
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(range(min = 1, max = 2048))]
        limit: Option<u32>,
    },
    Continue {
        revision: String,
        cursor: ModelsCursor,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentModelsPage")]
pub enum ModelsPage {
    Ready {
        revision: String,
        choices: Vec<ModelChoice>,
        refreshing: bool,
        complete: bool,
        next: Option<ModelsCursor>,
    },
    Changed,
}
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentModelsWatch")]
pub struct ModelsWatch {
    #[serde(default)]
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 2048))]
    pub limit: Option<u32>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentModelRead")]
pub struct ModelRead {
    pub backend: BackendPreference,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentModelResult")]
pub enum ModelResult {
    Ready {
        choice: Box<ModelChoice>,
    },
    Unavailable {
        message: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        temporary: bool,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSelectBackend")]
pub struct SelectBackend {
    pub session_id: String,
    pub backend: BackendPreference,
}
#[derive(Clone, Copy, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentRejection")]
pub enum Rejection {
    RoleNotFound,
    RoleDisabled,
    RoleInvalid,
    RoleBackendUnavailable,
    RoleThinkingLevelUnavailable,
    PermissionChangeRequiresUser,
    TitleInvalid,
    LabelsInvalid,
    ToolsUnavailable,
    Busy,
    WorkspaceUnavailable,
    SessionUnavailable,
    HistoryUnavailable,
    Closed,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentCreated")]
pub enum Created {
    Created { session: Box<Session> },
    Rejected { reason: Rejection },
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentMetadataResult")]
pub enum MetadataResult {
    Committed { session: Box<Session> },
    RevisionConflict { expected: u64, actual: u64 },
    Rejected { reason: Rejection },
}
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSendDelivery")]
pub enum SendDelivery {
    /// Deliver additional context, corrections, progress updates or guidance to ongoing work.
    /// Active model, Codex and Claude turns accept steering; agy interrupts and resumes where supported. Other executors queue.
    #[default]
    Steer,
    /// Defer this message until the current turn ends.
    Queue,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LookupSubmission {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub idempotency_key: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitMessage {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub idempotency_key: Option<String>,
    pub message: String,
    #[serde(default)]
    pub attachments: Vec<String>,
    pub backend: Option<BackendPreference>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum MessageSubmissionResult {
    Queued { message_id: String },
    Duplicate { message_id: String },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WithdrawSubmission {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub message_id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSend")]
pub struct Send {
    /// Agent Session IDs explicitly addressed by this Room message.
    #[serde(default)]
    pub mentions: Vec<String>,
    /// Original message ID in the destination Room.
    pub reply_to: Option<String>,
    /// Best-effort notification to the caller when this message finishes,
    /// fails or is cancelled, and once per pending interaction or authority blocker
    /// that needs attention. An attention notification keeps the completion watch.
    /// When registration is confirmed, the caller can yield rather than poll.
    /// The watch and task admission commit together;
    /// check the completion field of the send receipt.
    #[serde(default)]
    pub on_complete: Option<OnComplete>,
    /// Immutable user-selected excerpts; source metadata grants no read authority.
    #[serde(default)]
    #[schemars(length(max = 16))]
    pub quotes: Vec<maka_agent_facts::input::QuoteRef>,
    /// Silent per-turn pointer to the user's currently open Stage document (prefix-cache safe).
    #[serde(default)]
    pub stage_context: Option<maka_agent_facts::input::StageContextRef>,
    /// Defaults to steer (injects cleanly at the next step boundary without aborting in-flight tools).
    /// Pass queue to wait until the current turn finishes before delivering.
    #[serde(default)]
    pub delivery: Option<SendDelivery>,
    /// An active send must not start new work after Stop fences its original Run.
    pub expected_run_id: Option<maka_agent_facts::durable::RunId>,
    /// IDs of immutable user uploads in this Session; metadata is resolved by the owner.
    #[serde(default)]
    pub attachments: Vec<String>,
    /// Omission uses the session’s saved next-turn preference.
    pub backend: Option<BackendPreference>,
    #[schemars(length(min = 1))]
    pub session_id: String,

    pub message: String,
}
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentOnComplete")]
pub enum OnComplete {
    NotifyCaller,
    DeliverToUser,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentExecutorsRead")]
pub struct ExecutorsRead {}
#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentExecutors")]
pub struct Executors {
    pub executors: Vec<String>,
    pub setup: Vec<String>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentUploadAttachment")]
pub struct UploadAttachment {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub name: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub bytes: usize,
    #[schemars(regex(pattern = "^sha256:[a-f0-9]{64}$"))]
    pub digest: String,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentAttachmentUploadResult")]
pub enum AttachmentUploadResult {
    Uploaded { attachment: Attachment },
    Rejected { reason: AttachmentRejection },
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentAttachmentRejection")]
pub enum AttachmentRejection {
    InvalidFile,
    Closed,
    Archived,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAttachment")]
pub struct Attachment {
    pub session_id: String,
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentMarkRead")]
pub struct MarkRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub message_id: Option<String>,
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentMarkReadResult")]
pub enum MarkReadResult {
    Observed { session: Box<Session> },
    Rejected { reason: Rejection },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentStop")]
pub struct Stop {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub run_id: maka_agent_facts::durable::RunId,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWatch")]
pub struct Watch {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub after: u64,
}
/// Stable business-data origin, independent of package or activation revisions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDataSource")]
pub struct DataSource {
    pub state_domain: String,
    pub deployment: uuid::Uuid,
    pub namespace: maka_plugin_core::composition::InstanceId,
}
#[derive(Clone, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSession")]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_room: Option<HomeRoomRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_room_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_room_session_id: Option<String>,
    #[serde(default)]
    pub host_capabilities: HostCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_capability_ceiling: Option<HostCapabilities>,
    #[serde(default)]
    pub incognito: bool,
    pub kind: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_role: Option<crate::role::AppliedRole>,
    /// Session that initiated creation, independent of fork ancestry and task ownership.
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub parent_session_id: Option<String>,
    /// Whether a Baka descendant belongs in Chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baka_chat: Option<bool>,
    /// Ordered live ancestor session ids from immediate parent to top-level root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestor_ids: Vec<String>,
    /// Title of the immediate live parent session when this session is a child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_title: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<SessionBranch>")]
    pub branch: Option<SessionBranch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_system_prompt: bool,
    pub data_source: Box<DataSource>,
    pub permissions: WorkspacePermissions,
    pub boundary_revision: u64,
    pub binding: maka_sandbox::workspace::BindingStamp,
    pub id: String,
    pub title: String,
    pub labels: Vec<String>,
    pub workspace: Workspace,
    pub revision: u64,
    #[serde(default)]
    pub created_at: u64,
    pub updated_at: u64,
    pub archived: bool,
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub has_unread: bool,
    /// Number of unread Room messages for Room sessions; zero for other sessions.
    #[serde(default)]
    pub unread_count: u64,
    /// Whether notifications for this Room are muted.
    #[serde(default)]
    pub muted: bool,
    /// Whether an unarchived descendant conversation is currently working.
    #[serde(default)]
    pub has_active_children: bool,
    /// How many Agents are in this Room; absent for a conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_agents: Option<u32>,
    /// Exact durable visible tail accepted by markRead; independent of preview clocks.
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub tail_message_id: Option<String>,
    /// Message id last accepted by markRead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_read_message_id: Option<String>,
    pub activity: SessionActivity,
    /// Terminal outcome of the latest settled Run when the session is idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_terminal: Option<maka_agent_facts::durable::Terminal>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentWorkerProgressRead")]
pub struct WorkerProgressRead {
    pub parent_session_id: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentWorkerProgressKind")]
pub enum WorkerProgressKind {
    #[default]
    Working,
    Thinking,
    Generating,
    Summary,
    Command,
    Edit,
    Read,
    Tool,
    Approval,
    Question,
    Form,
    Permission,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentWorkerProgress")]
pub struct WorkerProgress {
    pub session_id: String,
    pub run_id: maka_agent_facts::durable::RunId,
    pub seq: u64,
    pub kind: WorkerProgressKind,
    pub detail: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentWorkerProgressFrame")]
pub struct WorkerProgressFrame {
    pub snapshot: bool,
    pub upsert: Vec<WorkerProgress>,
    pub remove: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSessionActivity")]
pub enum SessionActivity {
    Idle,
    Working,
    Waiting,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionPage")]
pub struct SessionPage {
    pub revision: String,
    pub needs_you_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_count: Option<u64>,
    #[schemars(length(max = 32))]
    pub sessions: Vec<Session>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub before: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub after: Option<String>,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentSendResult")]
pub enum SendResult {
    Posted {
        session_id: String,
        message_id: String,
        deliveries: Vec<maka_agent_facts::room::RoomDelivery>,
    },
    Rejected {
        session_id: String,
        reason: SendRejection,
        skills: Option<maka_skills::SkillInvocationResult>,
    },
    Started {
        session_id: String,
        run_id: maka_agent_facts::durable::RunId,
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completion: Option<CompletionRegistration>,
    },
    Queued {
        session_id: String,
        message_id: String,
        revision: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completion: Option<CompletionRegistration>,
    },
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentCompletionRegistration")]
pub enum CompletionRegistration {
    /// The notification watch was persisted; delivery remains best effort.
    Registered,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentSendRejection")]
pub enum SendRejection {
    ModelUnavailable,
    WorkspaceUnavailable,
    McpTrustRequired,
    SkillsUnavailable,
    TurnStopped,
    OriginalOperationUnsettled,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentStopped")]
pub struct Stopped {
    /// The original operation accepted a Stop intent for the existing Run, not
    /// proof of a new state write or physical cleanup. Missing/already-terminal
    /// preparation may return false; a terminal race after acceptance stays true.
    pub requested: bool,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDelivery")]
pub struct Delivery {
    pub sequence: u64,
    pub run_id: maka_agent_facts::durable::RunId,
    pub turn_id: String,
    pub fact: DeliveryFact,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentDeliveryFact")]
pub enum DeliveryFact {
    Opened {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backend: Option<RunBackend>,
    },
    ExecutorStarted,
    /// The original native assistant message starts here, not at executor admission.
    ExecutorMessageStarted {
        message_id: String,
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
    },
    ExecutorTextChanged {
        message_id: String,
        thinking: bool,
    },
    /// Canonical transcript facts changed; clients query bounded history.
    TranscriptChanged,
    StepEnded {
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
        /// The model/executor completed; this says nothing about tool business success.
        completed: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    },
    /// Primary streaming transport fell back to HTTP for subsequent attempts in this run.
    TransportFallback {
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
    },
    /// Stop or cancellation was requested for this run.
    StopRequested,
    PartCommitted {
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
        message_id: String,
        ordinal: u64,
    },
    Delta {
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
        part_id: String,
        text: String,
    },
    /// Complete model input was observed, not authorization to execute it.
    ToolInputReady {
        tool_use_id: String,
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
        name: String,
        provider_executed: bool,
    },
    /// Original Host admission, not a claim that the effect is currently using CPU.
    ToolDispatched {
        tool_use_id: String,
        name: String,
        title: Option<maka_agent_facts::display::Text>,
    },
    ToolRejected {
        tool_use_id: String,
    },
    ToolSettled {
        tool_use_id: String,
        settlement: maka_agent_facts::tool_call::ToolSettlement,
    },
    /// Provider-reported completion, distinct from a Host effect settlement.
    ProviderToolResult {
        tool_use_id: String,
        is_error: bool,
    },
    ExecutorToolStart {
        tool_use_id: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<maka_agent_facts::display::Text>,
    },
    ExecutorToolProgress {
        tool_use_id: String,
        /// The most recent at most 2048 codepoints of reported progress, not the complete result.
        text: String,
    },
    ExecutorToolResult {
        tool_use_id: String,
        is_error: bool,
    },
    Ended {
        failed: bool,
    },
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentContentKind")]
pub enum ContentKind {
    Text,
    Thinking,
}
impl From<maka_agent_facts::model::TextKind> for ContentKind {
    fn from(value: maka_agent_facts::model::TextKind) -> Self {
        match value {
            maka_agent_facts::model::TextKind::Text => Self::Text,
            maka_agent_facts::model::TextKind::Thinking => Self::Thinking,
        }
    }
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionRead")]
pub struct SessionRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiagnostics")]
pub struct Diagnostics {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub position: DiagnosticPosition,
}
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentDiagnosticPosition")]
pub enum DiagnosticPosition {
    Latest,
    Before {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        through: u64,
        #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
        sequence: u64,
    },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiagnostic")]
pub struct Diagnostic {
    pub sequence: u64,
    pub event_id: String,
    pub recorded_at: f64,
    pub detail: maka_agent_facts::diagnostics::DiagnosticDetail,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiagnosticPage")]
pub struct DiagnosticPage {
    pub through: u64,
    pub entries: Vec<Diagnostic>,
    pub next_before: Option<u64>,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentDiagnosticChange")]
pub struct DiagnosticChange {
    /// Latest diagnostic event sequence, independently of transcript progress.
    pub revision: u64,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentObservation")]
pub struct Observation {
    pub session: Session,
    /// Latest successful source turn at this observation's fence, or none while busy.
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<String>")]
    pub last_completed_turn_id: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<CompactionProgress>")]
    pub compacting: Option<CompactionProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remembered_backend: Option<BackendPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<SessionMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_run_id: Option<maka_agent_facts::durable::RunId>,
    pub through: u64,
    pub run: Option<Run>,
    pub parts: Vec<Part>,
    /// Replay starts for active tool display, read at the same fence as the run.
    pub tool_seeds: Vec<ToolSeed>,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentCompactionProgress")]
pub struct CompactionProgress {
    pub id: String,
    /// Original compaction start in milliseconds since the Unix epoch.
    pub started_at: u64,
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolSeed")]
pub struct ToolSeed {
    pub tool_use_id: String,
    pub start_sequence: u64,
}
/// Display-only model readings from the session backend.
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSessionMetrics")]
pub struct SessionMetrics {
    pub model_id: String,
    pub connection_id: Option<String>,
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub approximate: bool,
    /// The context count is the last completed request's baseline; newer additions are unknown.
    pub context_last_known: bool,
    /// Output tokens per second of model activity, when measured.
    pub output_tokens_per_second: Option<f64>,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRun")]
pub struct Run {
    pub backend: RunBackend,
    pub run_id: maka_agent_facts::durable::RunId,
    pub turn_id: String,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RunRecovery>,
}
/// Live recovery state while an active run is retrying after an interruption.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentRunRecovery")]
pub enum RunRecovery {
    Interrupted,
    TransportFallback,
}
/// Execution kind frozen at admission, independent of the next-turn preference.
#[derive(Clone, Copy, Debug, Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentRunBackend")]
pub enum RunBackend {
    Model,
    Executor,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentRunState")]
pub enum RunState {
    Admitted,
    Running,
    WaitingForUser,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPart")]
pub struct Part {
    pub start_sequence: u64,
    pub message_id: String,
    pub step_id: maka_agent_facts::durable::StepId,
    pub attempt_id: maka_agent_facts::durable::ModelAttemptId,
    pub part_id: String,
    pub text_kind: ContentKind,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentDeliveryPage")]
pub enum DeliveryPage {
    Room {
        through: u64,
        revision: u64,
    },
    Events {
        through: u64,
        next_after: u64,
        events: Vec<Delivery>,
    },
    Preview {
        page: PreviewPage,
    },
    Queue {
        queue: Queue,
    },
    Interactions {
        pending: PendingInteractions,
    },
}

/// Current display material, independent of the durable Events cursor.
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentPreviewPage")]
pub enum PreviewPage {
    Empty {
        host_epoch: String,
    },
    Cut {
        host_epoch: String,
        run_id: maka_agent_facts::durable::RunId,
        turn_id: String,
        step_id: maka_agent_facts::durable::StepId,
        attempt_id: maka_agent_facts::durable::ModelAttemptId,
        revision: u64,
        depends_on: u64,
        first: bool,
        last: bool,
        parts: Vec<PreviewPart>,
    },
}

#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentPreviewPart")]
pub struct PreviewPart {
    pub ordinal: Option<u64>,
    pub message_id: String,
    pub provider_part_id: Option<String>,
    pub started_at: f64,
    pub field: PreviewField,
    /// UTF-8 byte offset into the body, independent of JavaScript string length.
    pub offset: u64,
    pub total_bytes: u64,
    pub text: String,
}

#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentPreviewField")]
pub enum PreviewField {
    Text {
        text_kind: ContentKind,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        final_answer: bool,
    },
    ToolInput {
        tool_use_id: String,
        name: String,
        provider_executed: bool,
    },
}

#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQueue")]
pub struct Queue {
    pub revision: u64,
    pub entries: Vec<QueueEntry>,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQueueEntry")]
pub struct QueueEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<maka_agent_facts::message::MessageOrigin>,
    pub message_id: String,
    pub kind: QueueKind,
    #[schemars(length(max = 80))]
    pub preview: String,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentQueueKind")]
pub enum QueueKind {
    InFlight,
    Steering,
    Followup,
    Held,
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQueueMessage")]
pub struct QueueMessage {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub message_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
}
#[derive(Clone, Copy, Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentQueueMessageMissingReason")]
pub enum QueueMessageMissingReason {
    Delivered,
    Cancelled,
    Unknown,
}

#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentQueueMessageResult")]
pub enum QueueMessageResult {
    Ready {
        revision: u64,
        has_attachments: bool,
        message: String,
        quotes: Vec<maka_agent_facts::input::QuoteRef>,
    },
    RevisionConflict {
        expected: u64,
        actual: u64,
    },
    Missing {
        reason: QueueMessageMissingReason,
    },
}
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentQueueMutation")]
pub struct QueueMutation {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub expected_revision: u64,
    pub edit: QueueAction,
}
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentQueueAction")]
pub enum QueueAction {
    Retract {
        #[schemars(length(min = 1))]
        message_id: String,
    },
    Promote {
        #[schemars(length(min = 1))]
        message_id: String,
    },
    Update {
        #[schemars(length(min = 1))]
        message_id: String,

        message: String,
    },
    Reorder {
        #[schemars(length(min = 1))]
        message_ids: Vec<String>,
    },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentQueueMutationResult")]
pub enum QueueMutationResult {
    Committed { revision: u64 },
    RevisionConflict { expected: u64, actual: u64 },
    Rejected { reason: QueueRejection },
}
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentQueueRejection")]
pub enum QueueRejection {
    NotYourMessage,
    Closed,
    Missing,
    InFlight,
    InvalidEdit,
    ExecutionChanged,
    NotRunning,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryAttachment")]
pub struct HistoryAttachment {
    pub name: String,
    pub mime_type: String,
    pub bytes: u64,
    pub kind: maka_agent_facts::attachment::AttachmentKind,
}
#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryChunk")]
pub struct HistoryChunk {
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub imported_turn: Option<maka_agent_facts::history_snapshot::ImportedTurnOrdinal>,
    pub run_id: Option<maka_agent_facts::durable::RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_part: Option<maka_agent_ports::session::history::ModelPartIdentity>,
    /// Provider citation evidence, not assistant prose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_citation: bool,
    /// Structured source on the first fragment, with bounded display labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<maka_agent_ports::session::history::HistoryCitation>,
    /// Target ordinal belongs to the same model attempt as this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_anchor: Option<maka_agent_facts::model::CitationAnchor<u64>>,
    /// The original user input has quotes, directory references or inline references.
    /// Present only on the first fragment; display text cannot reconstruct these references.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_references: bool,
    /// Bounded quote display, present only on the first message fragment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<maka_agent_ports::session::history::HistoryQuote>,
    /// Turn-level Decision Model tool/skill recommendations, present only on the first user fragment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommendations: Option<maka_agent_ports::session::history::HistoryTurnRecommendations>,
    /// Part of the successfully completed native Turn's final output at `through`.
    /// Includes body text and source citations; never a Thinking field.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub final_output: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_info: Option<maka_agent_facts::model::QuickReplyInfo>,
    /// The provider identified this text as final before the Turn completed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub final_answer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<maka_agent_ports::session::history::HistoryModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<maka_agent_facts::message::MessageOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<maka_agent_ports::session::history::Compaction>,
    /// Display metadata only, on the first user-message fragment; no storage capability.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<HistoryAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<maka_agent_ports::session::history::TurnTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folded_work: Option<maka_agent_ports::session::history::FoldedWork>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<Box<maka_agent_ports::session::history::WorkGroup>>,
    pub field: maka_agent_ports::session::history::HistoryField,
    pub message_id: Option<String>,
    pub turn_id: Option<String>,
    pub timestamp: Option<u64>,
    pub role: Role,
    /// Stable display order; position remains the canonical source read address.
    pub order: HistoryOrder,
    pub position: RowPosition,
    pub offset: u64,
    pub total_bytes: u64,
    pub text: String,
    #[schemars(
        with = "maka_plugin_core::wire_schema::RequiredNullable<maka_agent_ports::session::history::Tool>"
    )]
    pub tool: Option<maka_agent_ports::session::history::Tool>,
}
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryRead")]
pub struct History {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: Option<u64>,
    pub position: HistoryPosition,
    #[serde(default)]
    pub include_thinking: bool,
    #[serde(default)]
    pub view: maka_agent_ports::session::history::HistoryView,
    #[serde(default)]
    pub thought: Option<Cursor>,
    /// Sequence fence at which the caller's tail WorkGroup was last summarized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub work_through: Option<u64>,
}
pub use maka_agent_ports::session::history::Position as HistoryPosition;
pub use maka_agent_ports::session::history::Prompt as HistoryPrompt;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryLandmarksRead")]
pub struct HistoryLandmarksRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentSetReplyStarred")]
pub struct SetReplyStarred {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub position: RowPosition,
    pub starred: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentStarredReply")]
pub struct StarredReply {
    pub position: RowPosition,
    pub order: HistoryOrder,
    pub turn_id: Option<String>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub imported_turn: Option<maka_agent_facts::history_snapshot::ImportedTurnOrdinal>,
    #[schemars(length(max = 96))]
    pub label: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentStarredReplies")]
pub struct StarredReplies {
    pub replies: Vec<StarredReply>,
}

/// Sampled canonical display positions, not a complete Turn outline or an
/// execution grant.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryLandmarks")]
pub struct HistoryLandmarks {
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
    #[schemars(length(max = 64))]
    pub landmarks: Vec<HistoryLandmark>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryLandmark")]
pub struct HistoryLandmark {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room_reply: Option<RoomReply>,
    #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
    pub imported_turn: Option<maka_agent_facts::history_snapshot::ImportedTurnOrdinal>,
    pub order: HistoryOrder,
    pub last_order: HistoryOrder,
    #[schemars(length(min = 1))]
    pub turn_id: Option<String>,
    pub position: RowPosition,
    pub last_position: RowPosition,
    #[schemars(length(max = 96))]
    pub label: String,
    /// The Host's attribution of the Turn's opening message, when it generated it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<maka_agent_facts::message::MessageOrigin>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryPromptRead")]
pub struct HistoryPromptRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub through: u64,
    pub position: RowPosition,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryRequestsRead")]
pub struct HistoryRequestsRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub through: u64,
    /// Any original row in the Run being inspected.
    pub position: RowPosition,
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub after: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryImagesRead")]
pub struct HistoryImagesRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub through: u64,
    /// Any original row in the Run whose images are listed.
    pub position: RowPosition,
    #[serde(default)]
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub after: Option<u64>,
}

/// The Run's tool results that produced images, oldest first, each with its call.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryImages")]
pub struct HistoryImages {
    pub tools: Vec<maka_agent_ports::session::history::Tool>,
    pub next: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequests")]
pub struct HistoryRequests {
    pub requests: Vec<HistoryRequest>,
    pub next: Option<u64>,
    pub run_terminated: bool,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequest")]
pub struct HistoryRequest {
    pub order: HistoryOrder,
    pub step_id: maka_agent_facts::durable::StepId,
    pub attempt_id: maka_agent_facts::durable::ModelAttemptId,
    pub model_id: String,
    pub purpose: maka_agent_facts::context::ModelPurpose,
    pub started_at: Option<u64>,
    pub first_token_at: Option<u64>,
    pub finished: Option<HistoryRequestFinished>,
    pub retry: Option<HistoryRequestRetry>,
    pub estimated_input_tokens: u64,
    pub context_window: Option<u64>,
    pub input_limit: Option<u64>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentHistoryRequestFinished")]
pub struct HistoryRequestFinished {
    pub at: u64,
    pub outcome: maka_agent_facts::accounting::Outcome,
    pub usage: maka_agent_facts::model::ModelUsage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_time_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(rename = "AgentHistoryRequestRetry")]
pub enum HistoryRequestRetry {
    Scheduled { at: u64 },
    Started,
    Cancelled,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistorySearch")]
pub struct HistorySearch {
    #[schemars(length(min = 1))]
    pub session_id: String,
    /// Original raw-event fence, shared with history reads.
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
    /// Exclusive transcript-row position; null starts a scan.
    pub after: Option<RowPosition>,
    /// Literal query; no normalization.
    #[schemars(length(min = 1))]
    pub query: String,
    /// False uses Unicode simple case folding, without locale or multi-character folding.
    pub case_sensitive: bool,
    /// Require no adjacent Unicode word character (Alphabetic, marks, decimal
    /// digits, connector punctuation or join controls); not dictionary segmentation.
    pub whole_word: bool,
    pub include_internal: bool,
    /// Optional allow-list of canonical fields to match during backend pagination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<maka_agent_ports::session::history::SourceField>>,
    /// Optional chat projection filter so in-conversation find only returns rows visible in chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_mode: Option<HistorySearchChatMode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(rename = "AgentHistorySearchChatMode")]
pub enum HistorySearchChatMode {
    Ordinary,
    Baka,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryMatch")]
pub struct HistoryMatch {
    pub order: HistoryOrder,
    /// Exact canonical field to read through the source query; history body may omit it.
    pub field: maka_agent_ports::session::history::SourceField,
    /// Exact transcript row. Open with HistoryPosition::Row at the same raw-event
    /// fence: Thinking for a thinking match, Body for every other source field.
    pub position: RowPosition,
    #[schemars(length(max = 384))]
    pub preview: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentHistorySearchPage")]
pub enum HistorySearchPage {
    Ready {
        through: u64,
        #[schemars(length(max = 16))]
        matches: Vec<HistoryMatch>,
        /// Continue even when this batch has no matches. Null is the end of the scan.
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<RowPosition>")]
        next_after: Option<RowPosition>,
    },
}

#[derive(Serialize, JsonSchema, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentHistoryPage")]
pub enum HistoryPage {
    Room {
        page: RoomHistoryPage,
    },
    Ready {
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<u64>")]
        through: Option<u64>,
        chunks: Vec<HistoryChunk>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<Cursor>")]
        before: Option<Cursor>,
        #[schemars(with = "maka_plugin_core::wire_schema::RequiredNullable<Cursor>")]
        after: Option<Cursor>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tail_thought: Option<Box<maka_agent_ports::session::history::WorkThought>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolved_anchor: Option<maka_agent_facts::history::HistoryRowAddress>,
    },
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomHistoryPage")]
pub struct RoomHistoryPage {
    pub items: Vec<RoomMessage>,
    pub through: u64,
    pub before: Option<String>,
    pub after: Option<String>,
    #[serde(default)]
    pub participants: Vec<maka_agent_facts::room::RoomMember>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomMessage")]
pub struct RoomMessage {
    pub id: String,
    pub sequence: u64,
    pub at: u64,
    pub author: maka_agent_facts::room::RoomAuthor,
    pub content: RoomContent,
    pub reply_to: Option<String>,
    pub mentions: Vec<String>,
    pub deliveries: Vec<maka_agent_facts::room::RoomDelivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published_evidence: Vec<maka_agent_facts::room::PublishedEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<u64>,
    #[serde(default)]
    pub reactions: Vec<maka_agent_facts::room::RoomReaction>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub delivery_states: Vec<maka_agent_facts::room::RoomDeliveryState>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomContent")]
pub struct RoomContent {
    pub text: String,
    pub attachments: Vec<HistoryAttachment>,
}

impl From<maka_agent_facts::room::RoomMessage> for RoomMessage {
    fn from(message: maka_agent_facts::room::RoomMessage) -> Self {
        Self {
            id: message.id,
            sequence: message.sequence,
            at: message.at,
            author: message.author,
            content: RoomContent {
                text: message.content.display_text.unwrap_or(message.content.text),
                attachments: message
                    .content
                    .attachments
                    .unwrap_or_default()
                    .into_iter()
                    .map(|attachment| HistoryAttachment {
                        name: attachment.name,
                        mime_type: attachment.mime_type,
                        bytes: attachment.bytes,
                        kind: attachment.kind,
                    })
                    .collect(),
            },
            reply_to: message.reply_to,
            mentions: message.mentions,
            deliveries: message.deliveries,
            published_evidence: message.published_evidence,
            edited_at: message.edited_at,
            deleted_at: message.deleted_at,
            reactions: message.reactions,
            pinned: message.pinned,
            delivery_states: message.delivery_states,
        }
    }
}

impl From<maka_agent_facts::room::RoomPage> for RoomHistoryPage {
    fn from(page: maka_agent_facts::room::RoomPage) -> Self {
        Self {
            through: page.through,
            before: page.before,
            after: page.after,
            items: page.items.into_iter().map(RoomMessage::from).collect(),
            participants: page.participants,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomStateRead")]
pub struct RoomStateRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomState")]
pub struct RoomStateView {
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
    pub members: Vec<maka_agent_facts::room::RoomMember>,
    pub pinned: Vec<RoomMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<maka_room_runtime::RoomLayout>,
}

impl From<maka_agent_facts::room::RoomState> for RoomStateView {
    fn from(state: maka_agent_facts::room::RoomState) -> Self {
        Self {
            session_id: state.session_id,
            topic: state.topic,
            default_responder: state.default_responder,
            owner_display_name: state.owner_display_name,
            owner_avatar_id: state.owner_avatar_id,
            muted: state.muted,
            members: state.members,
            pinned: state.pinned.into_iter().map(RoomMessage::from).collect(),
            layout: state.layout,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomSearchRead")]
pub struct RoomSearchRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub query: String,
    #[serde(default)]
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<u32>,
    #[serde(default)]
    #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
    pub before_sequence: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomSearchMatch")]
pub struct RoomSearchMatchView {
    pub message: RoomMessage,
    pub snippet: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomSearchResult")]
pub struct RoomSearchResult {
    pub items: Vec<RoomSearchMatchView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before_sequence: Option<u64>,
}

#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomManageAction")]
pub enum RoomManageAction {
    ReadCore,
    PreviewRemoval,
    SetLayout {
        layout: maka_room_runtime::RoomLayout,
    },
    AttachGuestAgent {
        local_session_id: String,
        agent_title: Option<String>,
    },
    DetachGuestAgent {
        local_session_id: String,
    },
    SetTopic {
        topic: String,
    },
    SetDefaultResponder {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_session_id: Option<String>,
    },
    SetMuted {
        muted: bool,
    },
    AddMembers {
        member_session_ids: Vec<String>,
    },
    RemoveMembers {
        member_session_ids: Vec<String>,
    },
    AddRemoteMember {
        root_id: String,
        session_id: String,
        #[serde(default)]
        member_title: Option<String>,
        #[serde(default)]
        root_name: Option<String>,
    },
    RemoveRemoteMember {
        root_id: String,
        session_id: String,
    },

    React {
        message_id: String,
        emoji: String,
        /// Omit to toggle; true to add, false to remove.
        #[serde(default)]
        add: Option<bool>,
    },
    Pin {
        message_id: String,
    },
    Unpin {
        message_id: String,
    },
    EditMessage {
        message_id: String,
        text: String,
    },
    DeleteMessage {
        message_id: String,
    },
    RenameGuestMember {
        membership_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        human_display_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
    },
    RenameMember {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root_id: Option<String>,
        #[schemars(length(min = 1))]
        session_id: String,
        display_name: String,
    },
    SetMemberAvatar {
        target: RoomAvatarTarget,
        #[schemars(length(min = 1))]
        data_base64: String,
    },
    ClearMemberAvatar {
        target: RoomAvatarTarget,
    },
    SetGuestAgent {
        #[serde(default)]
        local_session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
    },
    StopMessage {
        #[schemars(length(min = 1))]
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_session_id: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomAvatarTarget")]
pub enum RoomAvatarTarget {
    Owner,
    Member {
        #[schemars(length(min = 1))]
        session_id: String,
    },
    RemoteMember {
        #[schemars(length(min = 1))]
        root_id: String,
        #[schemars(length(min = 1))]
        session_id: String,
    },
    GuestHuman {
        #[schemars(length(min = 1))]
        membership_id: String,
    },
    GuestAgent {
        #[schemars(length(min = 1))]
        membership_id: String,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentRoomManage")]
pub struct RoomManage {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub action: RoomManageAction,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentRoomManageResult")]
pub enum RoomManageResult {
    RemovalPreview {
        exclusive_session_ids: Vec<String>,
        external_human_count: u64,
    },
    Core {
        core: maka_agent_facts::room::RoomCore,
    },
    LayoutUpdated {
        layout: maka_room_runtime::RoomLayout,
    },
    TopicUpdated {
        topic: String,
    },
    DefaultResponderUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_responder: Option<String>,
    },
    MutedUpdated {
        muted: bool,
    },
    MembersAdded {
        added: Vec<String>,
    },
    MembersRemoved {
        removed: Vec<String>,
        archived: Vec<String>,
        promoted: Vec<String>,
    },
    ReactionUpdated {
        message_id: String,
        emoji: String,
        present: bool,
    },
    PinUpdated {
        message_id: String,
        pinned: bool,
    },
    MessageUpdated {
        message: Box<RoomMessage>,
    },
    GuestMemberRenamed {
        membership_id: String,
        human_display_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
    },
    MemberRenamed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        root_id: Option<String>,
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_name: Option<String>,
        title: String,
    },
    MemberAvatarUpdated {
        target: RoomAvatarTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        avatar_id: Option<String>,
    },
    GuestAgentUpdated {
        membership_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_title: Option<String>,
    },
    MessageStopped {
        message: Box<RoomMessage>,
        retracted: Vec<String>,
        stopped: Vec<String>,
        skipped_shared: Vec<String>,
    },
}

impl From<maka_agent_ports::session::history::Page> for HistoryPage {
    fn from(value: maka_agent_ports::session::history::Page) -> Self {
        let maka_agent_ports::session::history::Page::Ready {
            through,
            chunks,
            before,
            after,
            tail_thought,
            resolved_anchor,
        } = value;
        HistoryPage::Ready {
            through,
            before,
            after,
            tail_thought,
            resolved_anchor,
            chunks: chunks
                .into_iter()
                .map(|chunk| HistoryChunk {
                    imported_turn: chunk.imported_turn,
                    run_id: chunk.run_id,
                    model_part: chunk.model_part,
                    source_citation: chunk.source_citation,
                    citation: chunk.citation,
                    citation_anchor: chunk.citation_anchor,
                    has_references: chunk.has_references,
                    quotes: chunk.quotes,
                    recommendations: chunk.recommendations,
                    final_output: chunk.final_output,
                    reply_info: chunk.reply_info,
                    final_answer: chunk.final_answer,
                    model: chunk.model,
                    origin: chunk.origin,
                    compaction: chunk.compaction,
                    attachments: chunk
                        .attachments
                        .into_iter()
                        .map(|attachment| HistoryAttachment {
                            name: attachment.name,
                            mime_type: attachment.mime_type,
                            bytes: attachment.bytes,
                            kind: attachment.kind,
                        })
                        .collect(),
                    timing: chunk.timing,
                    folded_work: chunk.folded_work,
                    work: chunk.work,
                    field: chunk.field,
                    message_id: chunk.message_id,
                    turn_id: chunk.turn_id,
                    timestamp: chunk.timestamp,
                    role: chunk.role,
                    order: chunk.order,
                    position: chunk.position,
                    offset: chunk.offset,
                    total_bytes: chunk.total_bytes,
                    text: chunk.text,
                    tool: chunk.tool,
                })
                .collect(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryTranscriptRead")]
pub struct HistoryTranscriptRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
    pub position: RowPosition,
    pub transcript_id: uuid::Uuid,
    pub offset: usize,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistoryTranscriptPage")]
pub struct HistoryTranscriptPage {
    pub offset: usize,
    pub total_bytes: usize,
    pub text: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentHistorySourceRead")]
pub struct HistorySourceRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
    pub source: HistorySourceReference,
    pub field: maka_agent_ports::session::history::SourceField,
    /// Optional JSON keys/array indices within arguments, result or receipt.
    #[serde(default)]
    pub path: Option<Vec<maka_agent_ports::session::history::SourceSegment>>,
    pub position: maka_agent_ports::session::history::SourcePosition,
}
#[derive(Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentHistorySourceReference")]
pub enum HistorySourceReference {
    Row {
        position: RowPosition,
    },
    ToolUse {
        #[schemars(length(min = 1))]
        tool_use_id: String,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(rename = "AgentHistorySourcePage")]
pub enum HistorySourcePage {
    Ready {
        through: u64,
        source: Box<maka_agent_ports::session::history::HistorySource>,
        /// Complete file-path evidence resolved on the Host for copying only.
        /// This is display text, never a filesystem capability or open command.
        #[serde(rename = "filePath", skip_serializing_if = "Option::is_none")]
        file_path: Option<String>,
    },
}

/// A bounded image read through an actual history source capability, without a live Root fence.
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentHistoryImagePage")]
pub enum HistoryImagePage {
    Ready {
        position: HistoryRowAddress,
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        offset: u64,
        #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[schemars(regex(pattern = "^image/(png|jpeg|gif|webp|avif)$"))]
        mime_type: String,
        #[schemars(regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        digest: String,
        #[schemars(
            length(max = 43692),
            regex(pattern = "^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$")
        )]
        data: String,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentToolImageRead")]
pub struct ToolImageRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub through: u64,
    pub position: RowPosition,
    /// Selects one of `HistoryToolResult.images`; absent when the content is the image.
    #[serde(default)]
    pub image: Option<u32>,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub offset: u64,
}
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentToolImagePage")]
pub enum ToolImagePage {
    Ready {
        through: u64,
        position: RowPosition,
        offset: u64,
        #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[schemars(regex(pattern = "^image/(png|jpeg|gif|webp|avif)$"))]
        mime_type: String,
        #[schemars(regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        digest: String,
        /// Standard padded Base64 of at most 32KiB of encoded image bytes.
        #[schemars(
            length(max = 43692),
            regex(pattern = "^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$")
        )]
        data: String,
    },
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAttachmentIsImageRead")]
pub struct AttachmentIsImageRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    #[schemars(length(min = 1))]
    pub id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAttachmentDescriptor")]
pub struct AttachmentDescriptor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub bytes: u64,
    pub is_image: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[schemars(rename = "AgentAttachmentImageRead")]
pub struct AttachmentImageRead {
    #[schemars(length(min = 1))]
    pub session_id: String,
    pub source: AttachmentImageSource,
    #[schemars(range(max = 9_007_199_254_740_991u64))]
    pub offset: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentAttachmentImageSource")]
pub enum AttachmentImageSource {
    Artifact {
        #[schemars(length(min = 1))]
        id: String,
    },
    Room {
        #[schemars(length(min = 1))]
        message_id: String,
        attachment_index: u32,
    },
    RoomAvatar {
        #[schemars(length(min = 1))]
        avatar_id: String,
    },
    Uploaded {
        #[schemars(length(min = 1))]
        id: String,
    },
    History {
        #[schemars(range(max = 9_007_199_254_740_991u64))]
        through: u64,
        position: RowPosition,
        attachment_index: u32,
    },
}
#[derive(Serialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[schemars(rename = "AgentAttachmentImagePage")]
pub enum AttachmentImagePage {
    Ready {
        source: AttachmentImageSource,
        offset: u64,
        #[schemars(range(min = 1, max = 9_007_199_254_740_991u64))]
        total_bytes: u64,
        #[schemars(regex(
            pattern = "^(image/(png|jpeg|gif|webp|avif)|audio/[a-z0-9.+-]+|video/[a-z0-9.+-]+)$"
        ))]
        mime_type: String,
        #[schemars(regex(pattern = "^sha256:[a-f0-9]{64}$"))]
        digest: String,
        /// Standard padded Base64 of at most 32KiB of encoded image bytes.
        #[schemars(
            length(max = 43692),
            regex(pattern = "^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$")
        )]
        data: String,
    },
}

#[derive(Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(rename = "AgentToolNames")]
pub struct ToolNames {
    pub names: Vec<String>,
}
pub fn contract() -> Contract {
    use crate::role::*;
    fn method<I: JsonSchema, O: JsonSchema>(mode: MethodMode) -> Method {
        Method {
            progress: None,
            mode,
            input: serde_json::to_value(schemars::schema_for!(I))
                .expect("input schema")
                .into(),
            output: serde_json::to_value(schemars::schema_for!(O))
                .expect("output schema")
                .into(),
            resources: BTreeMap::new(),
        }
    }
    Contract {
        name: "maka.agent.Agent".into(),
        version: 1,
        transport: Transport::Remote,
        interface: Interface::Service {
            methods: BTreeMap::from([
                ("roles".into(), method::<RolesRead, RolesView>(MethodMode::Query)),
                ("watchRoles".into(), method::<RolesRead, RolesView>(MethodMode::Subscription)),
                ("role".into(), method::<RoleRead, Option<RoleDetail>>(MethodMode::Query)),
                ("loadedMemories".into(), method::<LoadedMemoriesRead, Vec<LoadedMemory>>(MethodMode::Query)),
                ("memories".into(), method::<MemoriesRead, MemoryPage>(MethodMode::Query)),
                ("memory".into(), method::<MemoryRead, Option<MemoryRecord>>(MethodMode::Query)),
                ("changeMemory".into(), method::<MemoryChange, MemoryResult>(MethodMode::Mutation)),
                ("manageMemoryList".into(), method::<ManageMemoryList, ManageMemoryResult>(MethodMode::Query)),
                ("manageMemory".into(), method::<ManageMemory, ManageMemoryResult>(MethodMode::Mutation)),
                ("saveRole".into(), method::<RoleSave, RoleResult>(MethodMode::Mutation)),
                ("deleteRole".into(), method::<RoleDelete, RoleResult>(MethodMode::Mutation)),
                ("agentRole".into(), method::<AgentRoleToolInput, AgentRoleToolOutput>(MethodMode::Mutation)),
                ("sessionMcp".into(), method::<SessionMcp, SessionMcpAttached>(MethodMode::Subscription)),
                ("projectMcp".into(), method::<McpRead, McpView>(MethodMode::Query)),
                ("trustProjectMcp".into(), method::<McpTrust, McpTrustResult>(MethodMode::Mutation)),
                ("declineProjectMcp".into(), method::<McpTrust, McpDeclineResult>(MethodMode::Mutation)),
                (
                    "globalInstructions".into(),
                    method::<GlobalInstructionsRead, GlobalInstructionsView>(MethodMode::Query),
                ),
                (
                    "updateGlobalInstructions".into(),
                    method::<GlobalInstructionsUpdate, GlobalInstructionsUpdated>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "skillCandidates".into(),
                    method::<SkillCandidatesRead, SkillCandidates>(MethodMode::Query),
                ),
                (
                    "fileCandidates".into(),
                    method::<FileCandidatesRead, Option<FileCandidates>>(MethodMode::Subscription),
                ),
                (
                    "tools".into(),
                    Method {
                        progress: None,
                        mode: MethodMode::Query,
                        input: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}).into(),
                        output: schemars::schema_for!(ToolNames).into(),
                        resources: BTreeMap::new(),
                    },
                ),
                (
                    "goal".into(),
                    method::<GoalRead, GoalView>(MethodMode::Query),
                ),
                (
                    "watchGoal".into(),
                    method::<GoalRead, GoalView>(MethodMode::Subscription),
                ),
                (
                    "changeGoal".into(),
                    method::<GoalChange, GoalResult>(MethodMode::Mutation),
                ),
                (
                    "checklist".into(),
                    method::<ChecklistRead, Checklist>(MethodMode::Query),
                ),
                (
                    "predictNextMessage".into(),
                    method::<PredictNextMessage, MessagePrediction>(MethodMode::Mutation),
                ),
                (
                    "sample".into(),
                    Method {
                        progress: Some(schemars::schema_for!(SampleDelta).into()),
                        ..method::<SampleInput, SampleOutput>(MethodMode::Mutation)
                    },
                ),
                (
                    "polishDictation".into(),
                    method::<DictationPolishInput, DictationPolishResult>(MethodMode::Mutation),
                ),
                (
                    "watchWorkerProgress".into(),
                    method::<WorkerProgressRead, WorkerProgressFrame>(MethodMode::Subscription),
                ),
                (
                    "watchChecklist".into(),
                    method::<ChecklistRead, Checklist>(MethodMode::Subscription),
                ),
                (
                    "openBaka".into(),
                    method::<BakaOpen, BakaOpened>(MethodMode::Mutation),
                ),
                (
                    "markBakaRead".into(),
                    method::<BakaMarkRead, BakaOutbox>(MethodMode::Mutation),
                ),
                (
                    "respondBakaChoice".into(),
                    method::<BakaChoiceRespond, BakaChoiceRespondResult>(MethodMode::Mutation),
                ),
                (
                    "dismissBakaChoice".into(),
                    method::<BakaChoiceDismiss, BakaChoiceDismissResult>(MethodMode::Mutation),
                ),
                (
                    "bakaWorkItems".into(),
                    method::<BakaWorkItemsRead, BakaWorkItems>(MethodMode::Query),
                ),
                (
                    "watchBakaWorkItems".into(),
                    method::<BakaWorkItemsRead, BakaWorkItems>(MethodMode::Subscription),
                ),
                (
                    "changeBakaWorkItem".into(),
                    method::<BakaWorkChange, BakaWorkChanged>(MethodMode::Mutation),
                ),
                (
                    "bakaOutbox".into(),
                    method::<BakaOutboxRead, BakaOutbox>(MethodMode::Query),
                ),
                (
                    "realtimeConnections".into(),
                    method::<RealtimeConnections, Vec<RealtimeConnection>>(MethodMode::Query),
                ),
                (
                    "realtimeCall".into(),
                    method::<RealtimeStart, RealtimeUpdate>(MethodMode::Subscription),
                ),
                (
                    "realtimePush".into(),
                    method::<RealtimePush, ()>(MethodMode::Query),
                ),
                (
                    "watchDesktopOverlay".into(),
                    method::<DesktopOverlayRead, DesktopOverlayState>(MethodMode::Subscription),
                ),
                (
                    "watchBakaOutbox".into(),
                    method::<BakaOutboxRead, BakaOutbox>(MethodMode::Subscription),
                ),
                (
                    "schedules".into(),
                    method::<ScheduleRead, Schedules>(MethodMode::Query),
                ),
                (
                    "watchSchedules".into(),
                    method::<ScheduleRead, Schedules>(MethodMode::Subscription),
                ),
                (
                    "schedule".into(),
                    method::<ScheduleChange, ScheduleResult>(MethodMode::Mutation),
                ),
                (
                    "testScheduleScript".into(),
                    method::<ScheduleScriptTest, ScheduleScriptTestResult>(MethodMode::Mutation),
                ),
                (
                    "list".into(),
                    method::<List, SessionPage>(MethodMode::Query),
                ),
                (
                    "catalog".into(),
                    method::<List, SessionPage>(MethodMode::Subscription),
                ),
                (
                    "sessionMetadata".into(),
                    method::<SessionMetadataRead, SessionMetadataPage>(MethodMode::Query),
                ),
                (
                    "watchSessionMetadata".into(),
                    method::<SessionMetadataRead, SessionMetadataPage>(MethodMode::Subscription),
                ),
                (
                    "roomSpaceObserve".into(),
                    method::<RoomSpaceObserveInput, RoomSpaceObserveOutput>(MethodMode::Query),
                ),
                (
                    "roomSpaceAct".into(),
                    method::<RoomSpaceActInput, RoomSpaceActOutput>(MethodMode::Mutation),
                ),
                (
                    "roomSpaceConnect".into(),
                    method::<RoomSpaceConnectInput, RoomSpaceConnectFrame>(MethodMode::Subscription),
                ),
                (
                    "roomSpaceSend".into(),
                    method::<RoomSpaceSendInput, RoomSpaceSendOutput>(MethodMode::Query),
                ),
                (
                    "recall".into(),
                    method::<RecallQuery, RecallPage>(MethodMode::Subscription),
                ),
                (
                    "imports".into(),
                    method::<ImportsRead, ImportsPage>(MethodMode::Query),
                ),
                (
                    "import".into(),
                    method::<ImportChange, ImportResult>(MethodMode::Mutation),
                ),
                (
                    "importDirectories".into(),
                    method::<Directories, DirectoryPage>(MethodMode::Query),
                ),
                (
                    "projects".into(),
                    method::<ProjectsRead, ProjectsPage>(MethodMode::Query),
                ),
                (
                    "project".into(),
                    method::<ProjectChange, ProjectResult>(MethodMode::Mutation),
                ),
                (
                    "sessionGroups".into(),
                    method::<SessionGroupsRead, SessionGroupsView>(MethodMode::Query),
                ),
                (
                    "watchSessionGroups".into(),
                    method::<SessionGroupsRead, SessionGroupsView>(MethodMode::Subscription),
                ),
                (
                    "changeSessionGroup".into(),
                    method::<SessionGroupChange, SessionGroupResult>(MethodMode::Mutation),
                ),
                ("mcpConfigurations".into(), method::<McpConfigurations, McpConfigurationList>(MethodMode::Query)),
                ("manageMcpServer".into(), method::<McpConfigurationChange, McpConfigurationResult>(MethodMode::Mutation)),
                ("setProjectMcpDecision".into(), method::<McpProjectTrustChange, McpProjectTrustChangeResult>(MethodMode::Mutation)),
                (
                    "directories".into(),
                    method::<Directories, DirectoryPage>(MethodMode::Query),
                ),
                (
                    "selectWorkspace".into(),
                    method::<DirectoryPath, Option<Workspace>>(MethodMode::Query),
                ),
                (
                    "observe".into(),
                    method::<SessionRead, Observation>(MethodMode::Query),
                ),
                (
                    "diagnostics".into(),
                    method::<Diagnostics, DiagnosticPage>(MethodMode::Query),
                ),
                (
                    "watchDiagnostics".into(),
                    method::<SessionRead, DiagnosticChange>(MethodMode::Subscription),
                ),
                (
                    "history".into(),
                    method::<History, HistoryPage>(MethodMode::Query),
                ),
                ("roomInvites".into(), method::<RoomStateRead, RoomInvites>(MethodMode::Query)),
                ("createRoomInvite".into(), method::<CreateRoomInvite, RoomInviteCreated>(MethodMode::Mutation)),
                ("revokeRoomInvite".into(), method::<RevokeRoomInvite, bool>(MethodMode::Mutation)),
                ("previewRoomInvite".into(), method::<PreviewRoomInvite, RoomInvitePreview>(MethodMode::Query)),
                ("joinRoom".into(), method::<JoinRoom, RoomJoined>(MethodMode::Mutation)),
                ("leaveRoom".into(), method::<LeaveRoom, bool>(MethodMode::Mutation)),
                ("joinedRooms".into(), method::<JoinedRoomsRead, JoinedRooms>(MethodMode::Query)),
                ("roomPost".into(), method::<PostToRoom, SendResult>(MethodMode::Mutation)),
                ("watchRoom".into(), method::<RoomStateRead, RoomWatermark>(MethodMode::Subscription)),
                (
                    "roomState".into(),
                    method::<RoomStateRead, RoomStateView>(MethodMode::Query),
                ),
                (
                    "roomCore".into(),
                    method::<RoomStateRead, maka_agent_facts::room::RoomCore>(MethodMode::Query),
                ),
                (
                    "roomSearch".into(),
                    method::<RoomSearchRead, RoomSearchResult>(MethodMode::Query),
                ),
                (
                    "roomManage".into(),
                    method::<RoomManage, RoomManageResult>(MethodMode::Mutation),
                ),
                (
                    "historyLandmarks".into(),
                    method::<HistoryLandmarksRead, HistoryLandmarks>(MethodMode::Query),
                ),
                (
                    "starredReplies".into(),
                    method::<SessionRead, StarredReplies>(MethodMode::Query),
                ),
                (
                    "watchStarredReplies".into(),
                    method::<SessionRead, StarredReplies>(MethodMode::Subscription),
                ),
                (
                    "setReplyStarred".into(),
                    method::<SetReplyStarred, bool>(MethodMode::Mutation),
                ),
                (
                    "historyPrompt".into(),
                    method::<HistoryPromptRead, Option<HistoryPrompt>>(MethodMode::Query),
                ),
                (
                    "historyRequests".into(),
                    method::<HistoryRequestsRead, HistoryRequests>(MethodMode::Query),
                ),
                (
                    "historyRequestContext".into(),
                    method::<HistoryRequestContextRead, HistoryRequestContext>(MethodMode::Query),
                ),
                (
                    "historyTranscript".into(),
                    method::<HistoryTranscriptRead, HistoryTranscriptPage>(MethodMode::Query),
                ),
                (
                    "historyImages".into(),
                    method::<HistoryImagesRead, HistoryImages>(MethodMode::Query),
                ),
                (
                    "search".into(),
                    method::<HistorySearch, HistorySearchPage>(MethodMode::Query),
                ),
                (
                    "source".into(),
                    method::<HistorySourceRead, HistorySourcePage>(MethodMode::Query),
                ),
                (
                    "toolImage".into(),
                    method::<ToolImageRead, ToolImagePage>(MethodMode::Query),
                ),
                (
                    "attachmentIsImage".into(),
                    method::<AttachmentIsImageRead, bool>(MethodMode::Query),
                ),
                (
                    "attachmentDescriptor".into(),
                    method::<AttachmentIsImageRead, Option<AttachmentDescriptor>>(MethodMode::Query),
                ),
                (
                    "attachmentImage".into(),
                    method::<AttachmentImageRead, AttachmentImagePage>(MethodMode::Query),
                ),
                (
                    "create".into(),
                    method::<Create, Created>(MethodMode::Mutation),
                ),
                (
                    "previewHistoryCheckpoint".into(),
                    method::<SessionRead, HistoryCheckpointInventory>(MethodMode::Query),
                ),
                (
                    "publishCheckpoint".into(),
                    method::<CheckpointPublish, CheckpointPublication>(MethodMode::Mutation),
                ),
                (
                    "checkpointReceipt".into(),
                    method::<CheckpointReceiptRead, CheckpointReceipt>(MethodMode::Query),
                ),
                (
                    "historyCheckpointHead".into(),
                    method::<SessionRead, Option<HistoryCheckpointHead>>(MethodMode::Query),
                ),
                (
                    "readHistoryCheckpoint".into(),
                    method::<HistoryCheckpointRead, Option<HistoryCheckpointFrame>>(MethodMode::Subscription),
                ),
                ("loadHistoryCheckpoint".into(), method::<HistoryCheckpointRead, CheckpointLoad>(MethodMode::Mutation)),
                ("prepareCheckpoint".into(), method::<CheckpointPrepare, CheckpointPrepared>(MethodMode::Mutation)),
                ("activateCheckpoint".into(), method::<CheckpointActivate, CheckpointActivated>(MethodMode::Mutation)),
                ("restoreSessionCheckpoint".into(), method::<SessionCheckpointRestore, SessionCheckpointRestored>(MethodMode::Mutation)),
                ("sessionCheckpointRestoreReceipt".into(), method::<SessionCheckpointRestoreReceiptRead, SessionCheckpointRestoreReceipt>(MethodMode::Query)),
                ("historyCheckpointLoadReceipt".into(), method::<CheckpointLoadReceiptRead, CheckpointLoadReceipt>(MethodMode::Query)),
                ("loadedHistoryCheckpointHistory".into(), method::<CheckpointHistoryRead, HistoryPage>(MethodMode::Query)),
                ("loadedHistoryCheckpointSource".into(), method::<CheckpointSourceRead, maka_agent_ports::session::history::HistorySource>(MethodMode::Query)),
                ("loadedHistoryCheckpointToolImage".into(), method::<CheckpointToolImageRead, HistoryImagePage>(MethodMode::Query)),
                ("loadedHistoryCheckpointAttachmentImage".into(), method::<CheckpointAttachmentImageRead, HistoryImagePage>(MethodMode::Query)),
                ("loadedHistoryCheckpointArtifacts".into(), method::<CheckpointArtifactsRead, CheckpointArtifacts>(MethodMode::Query)),
                ("loadedHistoryCheckpointArtifact".into(), method::<CheckpointArtifactRead, Option<CheckpointArtifactChunk>>(MethodMode::Subscription)),
                (
                    "fork".into(),
                    method::<Fork, ForkResult>(MethodMode::Mutation),
                ),
                (
                    "forkReceipt".into(),
                    method::<ForkReceipt, ForkReceiptResult>(MethodMode::Query),
                ),
                (
                    "listFiles".into(),
                    method::<FileListRead, FilePage>(MethodMode::Query),
                ),
                (
                    "listDirectory".into(),
                    method::<DirectoryListRead, DirectoryListPage>(MethodMode::Query),
                ),
                (
                    "watchFiles".into(),
                    method::<FileWatch, FileChange>(MethodMode::Subscription),
                ),
                (
                    "saveFile".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "content".into(), maka_plugin_core::contract::text_resource_type().required(),
                        )]),
                        ..method::<SaveFile, SaveFileResult>(MethodMode::Mutation)
                    },
                ),
                (
                    "resolveRevealTarget".into(),
                    method::<WorkspaceFileReveal, String>(MethodMode::Query),
                ),
                (
                    "resolveFileLink".into(),
                    method::<FileLinkRead, FileReadPath>(MethodMode::Query),
                ),
                (
                    "readFile".into(),
                    method::<FileRead, Option<FileReadPart>>(MethodMode::Subscription),
                ),
                (
                    "readRemoteImage".into(),
                    method::<RemoteImageRead, Option<FileReadPart>>(MethodMode::Subscription),
                ),
                (
                    "readFileRange".into(),
                    method::<FileRangeRead, FileRangeResult>(MethodMode::Query),
                ),
                (
                    "readDocxPreview".into(),
                    method::<DocxPreviewRead, DocxPreviewResult>(MethodMode::Query),
                ),
                (
                    "previewSpreadsheet".into(),
                    method::<SpreadsheetPreviewRead, SpreadsheetPreviewResult>(MethodMode::Query),
                ),
                (
                    "context".into(),
                    method::<ContextRead, ContextReport>(MethodMode::Query),
                ),
                (
                    "gitStatus".into(),
                    method::<GitSessionRead, Option<GitStatus>>(MethodMode::Query),
                ),
                (
                    "gitDiff".into(),
                    method::<GitDiffRead, Option<GitDiff>>(MethodMode::Query),
                ),
                (
                    "gitWorkspaceDiff".into(),
                    method::<GitWorkspaceDiffRead, Option<GitWorkspaceDiff>>(MethodMode::Query),
                ),
                (
                    "gitRevisions".into(),
                    method::<GitSessionRead, Option<GitRevisions>>(MethodMode::Query),
                ),
                (
                    "gitCompare".into(),
                    method::<GitCompareRead, Option<GitCompare>>(MethodMode::Query),
                ),
                (
                    "gitCompareDiff".into(),
                    method::<GitCompareDiffRead, Option<GitDiff>>(MethodMode::Query),
                ),
                (
                    "githubPullRequests".into(),
                    method::<GitHubPullRequestsRead, GitHubPullRequestsResult>(MethodMode::Query),
                ),
                (
                    "githubPullRequestDetail".into(),
                    method::<GitHubPullDetailRead, GitHubPullDetailResult>(MethodMode::Query),
                ),
                (
                    "githubPullRequestFileDiff".into(),
                    method::<GitHubPullFileDiffRead, GitHubPullFileDiff>(MethodMode::Query),
                ),
                (
                    "githubSubmitReview".into(),
                    method::<GitHubSubmitReviewInput, GitHubSubmitReviewResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "githubReplyComment".into(),
                    method::<GitHubReplyCommentInput, GitHubReplyCommentResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "githubCommentPullRequest".into(),
                    method::<GitHubIssueCommentInput, GitHubReplyCommentResult>(
                        MethodMode::Mutation,
                    ),
                ),
                (
                    "saveGitHubToken".into(),
                    Method {
                        resources: BTreeMap::from([(
                            "secret".into(),
                            ResourceType {
                                name: "maka.text.utf8".into(),
                                version: 1,
                            }
                            .required(),
                        )]),
                        ..method::<GitHubTokenKey, GitHubTokenResult>(MethodMode::Mutation)
                    },
                ),
                (
                    "deleteGitHubToken".into(),
                    method::<GitHubTokenKey, GitHubTokenResult>(MethodMode::Mutation),
                ),
                (
                    "codeDefinition".into(),
                    method::<CodeDefinitionRead, CodeDefinitionResult>(MethodMode::Query),
                ),
                (
                    "codeReferences".into(),
                    method::<CodeReferencesRead, CodeReferencesResult>(MethodMode::Query),
                ),
                (
                    "codeHover".into(),
                    method::<CodeHoverRead, Option<CodeHoverResult>>(MethodMode::Query),
                ),
                (
                    "snapshotPatch".into(),
                    method::<ExecutionRead, PatchResult>(MethodMode::Mutation),
                ),
                (
                    "readPatch".into(),
                    method::<PatchRead, PatchPage>(MethodMode::Query),
                ),
                (
                    "metadata".into(),
                    method::<Metadata, MetadataResult>(MethodMode::Mutation),
                ),
                (
                    "changeSession".into(),
                    method::<ChangeSession, SessionChanged>(MethodMode::Mutation),
                ),
                (
                    "changeSessionWorkspace".into(),
                    method::<ChangeSessionWorkspace, SessionWorkspaceChanged>(MethodMode::Mutation),
                ),
                (
                    "sessionWorkspaceAvailable".into(),
                    method::<SessionRead, bool>(MethodMode::Query),
                ),
                (
                    "selectBackend".into(),
                    method::<SelectBackend, MetadataResult>(MethodMode::Mutation),
                ),
                ("lookupSubmission".into(), method::<LookupSubmission, Option<String>>(MethodMode::Query)),
                ("submitMessage".into(), method::<SubmitMessage, MessageSubmissionResult>(MethodMode::Mutation)),
                ("withdrawSubmission".into(), method::<WithdrawSubmission, WithdrawalResult>(MethodMode::Mutation)),
                // Authorizes the entire bounded run against the immutable selected
                // account/model. A started reply is not a terminal business verdict.
                (
                    "send".into(),
                    method::<Send, SendResult>(MethodMode::Mutation),
                ),
                ("models".into(), method::<ModelsRead, ModelsPage>(MethodMode::Query)),
                ("watchModels".into(), method::<ModelsWatch, ModelsPage>(MethodMode::Subscription)),
                ("model".into(), method::<ModelRead, ModelResult>(MethodMode::Query)),
                ("externalAgents".into(),method::<crate::external::ExternalAgentsRead, crate::external::ExternalAgents>(MethodMode::Query)),
                ("externalAcpCandidates".into(),method::<crate::external::ExternalAcpCandidatesRead, crate::external::ExternalAcpCandidates>(MethodMode::Query)),
                (
                    "testExternalAcpAgent".into(),
                    method::<
                        crate::external::ExternalAcpTestRead,
                        crate::external::ExternalAcpTestResult,
                    >(MethodMode::Mutation),
                ),
                ("externalUsageLimits".into(),method::<crate::external::ExternalUsageLimitsRead, crate::external::ExternalUsageLimits>(MethodMode::Query)),
                (
                    "executorSetup".into(),
                    Method {
                        mode: MethodMode::Mutation,
                        input: schemars::schema_for!(crate::executor::setup::Input).into(),
                        output: schemars::schema_for!(crate::executor::setup::Outcome).into(),
                        progress: Some(
                            schemars::schema_for!(crate::executor::setup::Progress).into(),
                        ),
                        resources: BTreeMap::new(),
                    },
                ),
                (
                    "executors".into(),
                    method::<ExecutorsRead, Executors>(MethodMode::Query),
                ),
                (
                    "uploadAttachment".into(),
                    Method {
                        progress: None,
                        resources: BTreeMap::from([(
                            "file".into(),
                            maka_plugin_core::contract::binary_resource_type().required(),
                        )]),
                        ..method::<UploadAttachment, AttachmentUploadResult>(MethodMode::Mutation)
                    },
                ),
                (
                    "execution".into(),
                    method::<ExecutionRead, ExecutionResult>(MethodMode::Query),
                ),
                ("work".into(), method::<WorkRead, Work>(MethodMode::Query)),
                ("workReadiness".into(), method::<WorkRead, WorkReadiness>(MethodMode::Query)),
                (
                    "compactionPrompt".into(),
                    method::<SessionRead, CompactionPrompt>(MethodMode::Query),
                ),
                (
                    "setCompactionPrompt".into(),
                    method::<SetCompactionPrompt, MetadataResult>(MethodMode::Mutation),
                ),
                (
                    "systemPrompt".into(),
                    method::<SessionRead, SessionSystemPrompt>(MethodMode::Query),
                ),
                (
                    "setSystemPrompt".into(),
                    method::<SetSessionSystemPrompt, MetadataResult>(MethodMode::Mutation),
                ),
                (
                    "compact".into(),
                    method::<Compact, CompactResult>(MethodMode::Mutation),
                ),
                (
                    "continuationAvailability".into(),
                    method::<ExecutionRead, ContinuationAvailability>(MethodMode::Query),
                ),
                (
                    "continueRun".into(),
                    method::<ContinueRun, ContinuationResult>(MethodMode::Mutation),
                ),
                ("stop".into(), method::<Stop, Stopped>(MethodMode::Mutation)),
                (
                    "markRead".into(),
                    method::<MarkRead, MarkReadResult>(MethodMode::Mutation),
                ),
                (
                    "queue".into(),
                    method::<SessionRead, Queue>(MethodMode::Query),
                ),
                (
                    "queueMessage".into(),
                    method::<QueueMessage, QueueMessageResult>(MethodMode::Query),
                ),
                (
                    "editQueue".into(),
                    method::<QueueMutation, QueueMutationResult>(MethodMode::Mutation),
                ),
                (
                    "pendingInteractions".into(),
                    method::<SessionRead, PendingInteractions>(MethodMode::Query),
                ),
                (
                    "interaction".into(),
                    method::<InteractionRead, maka_agent_facts::interaction::InteractionRecord>(
                        MethodMode::Query,
                    ),
                ),
                ("hostPermissions".into(), method::<HostPermissionsRead, HostPermissions>(MethodMode::Query)),
                (
                    "systemPermissionStatus".into(),
                    method::<InteractionRead, SystemPermissionStatus>(MethodMode::Query),
                ),
                (
                    "requestSystemPermission".into(),
                    method::<RequestSystemPermission, SystemPermissionStatus>(MethodMode::Mutation),
                ),
                (
                    "respond".into(),
                    method::<InteractionRespond, InteractionResult>(MethodMode::Mutation),
                ),
                (
                    "quickToolsConnect".into(),
                    method::<QuickToolsConnect, QuickToolsClientEvent>(MethodMode::Subscription),
                ),
                (
                    "quickToolsSync".into(),
                    method::<QuickToolsSync, QuickToolsSyncResult>(MethodMode::Query),
                ),
                (
                    "quickToolsApplyResult".into(),
                    method::<QuickToolsApplyReply, QuickToolsApplyAck>(MethodMode::Query),
                ),
                (
                    "sessionList".into(),
                    method::<SessionListInput, SessionListOutput>(MethodMode::Query),
                ),
                (
                    "sessionRead".into(),
                    method::<SessionReadInput, SessionReadResult>(MethodMode::Query),
                ),
                (
                    "sessionCreate".into(),
                    method::<SessionCreateInput, SessionCreateOutput>(MethodMode::Mutation),
                ),
                (
                    "sessionSend".into(),
                    method::<SessionSendInput, SendResult>(MethodMode::Mutation),
                ),
                (
                    "sessionStop".into(),
                    method::<SessionStopInput, SessionStopOutput>(MethodMode::Mutation),
                ),
                (
                    cross_root::READ.into(),
                    method::<maka_agent_facts::read::ReadInput, cross_root::ReadOutput>(MethodMode::Query),
                ),
                (
                    cross_root::LIST.into(),
                    method::<SessionListInput, SessionListOutput>(MethodMode::Query),
                ),
                (
                    cross_root::DELIVER.into(),
                    Method {
                        resources: BTreeMap::from([(
                            "attachments".into(),
                            maka_plugin_core::contract::binary_resource_type().optional(),
                        )]),
                        ..method::<cross_root::DeliveryRequest, serde_json::Value>(
                            MethodMode::Mutation,
                        )
                    },
                ),
                (
                    "sessionManage".into(),
                    method::<SessionManageInput, SessionManageOutput>(MethodMode::Mutation),
                ),
                (
                    "watch".into(),
                    method::<Watch, DeliveryPage>(MethodMode::Subscription),
                ),
            ]),
        },
    }
}

pub mod cross_root;
pub mod memory;
pub use memory::*;

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "AgentRoomReply")]
pub struct RoomReply {
    pub session_id: String,
    pub message_id: String,
}

#[cfg(test)]
mod compatibility_tests {
    use super::contract;
    use maka_plugin_core::contract::Interface;

    fn strip_property(value: &mut serde_json::Value, key: &str) -> usize {
        let mut removed = 0;
        match value {
            serde_json::Value::Object(map) => {
                if let Some(serde_json::Value::Object(props)) = map.get_mut("properties")
                    && props.remove(key).is_some()
                {
                    removed += 1;
                }
                if let Some(serde_json::Value::Array(req)) = map.get_mut("required") {
                    req.retain(|v| v.as_str() != Some(key));
                }
                for child in map.values_mut() {
                    removed += strip_property(child, key);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    removed += strip_property(item, key);
                }
            }
            _ => {}
        }
        removed
    }

    #[test]
    fn older_agent_v1_snapshot_without_has_system_prompt_accepts_current_agent_export() {
        let current = contract();
        let mut legacy = current.clone();
        let mut stripped = 0;
        if let Interface::Service { methods } = &mut legacy.interface {
            for method in methods.values_mut() {
                let mut schema = serde_json::to_value(&method.output).unwrap();
                stripped += strip_property(&mut schema, "hasSystemPrompt");
                method.output = schema.into();
            }
        }
        assert!(
            stripped > 0,
            "expected hasSystemPrompt in current Agent@1 output schemas"
        );
        legacy
            .check_accepts(&current)
            .expect("older full Agent@1 import snapshot must accept additive output field");
    }
}
