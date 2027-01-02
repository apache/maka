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

// Generated from Rust runtime schemas. Run npm run schema:generate -w @maka-agent/plugin-sdk.
import type * as Runtime from './runtime.js';

export type AgentAgentRoleInput_AgentRoleToolAction = 'list' | 'read' | 'save' | 'delete';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentAgentRoleInput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentAgentRoleInput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentAgentRoleInput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentAgentRoleInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentAgentRoleInput_AgentExecutorSelection;
    };
export type AgentAgentRoleInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentAgentRoleInput_ExecutorEffort = string;
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentAgentRoleInput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentAgentRoleInput_RoleWorkspace = 'same' | 'worktree';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentAgentRoleOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentAgentRoleOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentAgentRoleOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentAgentRoleOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentAgentRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentAgentRoleOutput_AgentExecutorSelection;
    };
export type AgentAgentRoleOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentAgentRoleOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentAgentRoleOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentAgentRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentAgentRoleOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentAgentRoleOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentAgentRoleOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentAgentRoleOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
export type AgentAgentRoleOutput_RoleResult =
  | {
      kind: 'saved';
      role: AgentAgentRoleOutput_RoleDetail;
    }
  | {
      kind: 'deleted';
      slug: AgentAgentRoleOutput_RoleSlug;
      location: AgentAgentRoleOutput_RoleLocation;
    }
  | {
      kind: 'notFound';
    }
  | {
      kind: 'conflict';
      actualDigest: string;
    }
  | {
      kind: 'slugConflict';
    }
  | {
      kind: 'invalidInput';
      field: string;
    }
  | {
      kind: 'locationUnavailable';
    }
  | {
      kind: 'permissionDenied';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    };
export type AgentBakaOutboxOutput_RunId = string;
export type AgentBakaOutboxOutput_CallSpeaker = 'user' | 'baka';
export type AgentBakaOutboxOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentBakaOutboxOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
/**
 * Selection cardinality for an inline Baka decision prompt.
 */
export type AgentBakaOutboxOutput_AgentBakaChoiceMode = 'single' | 'multi';
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentBakaOutboxOutput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentBakaOutboxOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentBakaOutboxOutput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentBakaOutboxOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentBakaOutboxOutput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentBakaOutboxOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentBakaWorkItemsOutput_AgentWorkMode = 'delegated' | 'direct';
export type AgentBakaWorkItemsOutput_AgentWorkBucket = 'needs_you' | 'in_progress' | 'done';
export type AgentBakaWorkItemsOutput_AgentWorkItemOverride = 'proposed' | 'blocked';
/**
 * Selection cardinality for an inline Baka decision prompt.
 */
export type AgentBakaWorkItemsOutput_AgentBakaChoiceMode = 'single' | 'multi';
export type AgentBakaWorkItemsOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentBakaWorkItemsOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
export type AgentChangeBakaWorkItemInput_AgentWorkMode = Runtime.AgentWorkMode;
export type AgentChangeMemoryOutput_MemorySource = 'user' | 'baka';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentCheckpointReceiptInput_InstanceId = string[];
export type AgentCheckpointReceiptInput_Transport = 'local' | 'remote';
export type AgentCheckpointReceiptInput_RecoveryProtocol = 'journal_v1';
export type AgentCheckpointReceiptInput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentCheckpointReceiptOutput_InstanceId = string[];
export type AgentCheckpointReceiptOutput_Transport = 'local' | 'remote';
export type AgentCheckpointReceiptOutput_RecoveryProtocol = 'journal_v1';
/**
 * Unresolved and Unknown may advance to authoritative original evidence.
 * Returned and NotExecuted are immutable; handler errors are Returned too.
 */
export type AgentCheckpointReceiptOutput_OperationOutcome =
  | {
      kind: 'unresolved';
    }
  | {
      kind: 'returned';
      result: AgentCheckpointReceiptOutput_OperationResult;
    }
  | {
      kind: 'not_executed';
      proof: AgentCheckpointReceiptOutput_NotExecutedProof;
    }
  | {
      kind: 'unknown';
      diagnostic: string;
    };
/**
 * A definite handler return. Failure does not imply absence of side effects.
 */
export type AgentCheckpointReceiptOutput_OperationResult =
  | {
      kind: 'success';
      value: unknown;
    }
  | {
      kind: 'failure';
      diagnostic: string;
    };
/**
 * An observation of a provider fence, not a capability to create that fence.
 * Only the original provider may establish this proof before handler start.
 */
export type AgentCheckpointReceiptOutput_NotExecutedProof = {
  kind: 'provider_prevented_before_start';
};
export type AgentCheckpointReceiptOutput_OperationCleanup =
  | {
      kind: 'unconfirmed';
    }
  | {
      kind: 'confirmed';
    }
  | {
      kind: 'failed';
      diagnostic: string;
    };
export type AgentCheckpointReceiptOutput_AgentHistoryCheckpointState =
  | {
      kind: 'capturing';
    }
  | {
      kind: 'prepared';
    }
  | {
      kind: 'published';
      head: AgentCheckpointReceiptOutput_AgentHistoryCheckpointHead;
    }
  | {
      kind: 'conflict';
      actual?: string | null;
    }
  | {
      kind: 'interrupted';
    }
  | {
      kind: 'unavailable';
    };
export type AgentCheckpointReceiptOutput_AgentCheckpointContinuation =
  | {
      kind: 'ordinary_native_v1';
    }
  | {
      kind: 'unavailable';
      reason: AgentCheckpointReceiptOutput_AgentCheckpointContinuationRejection;
    };
export type AgentCheckpointReceiptOutput_AgentCheckpointContinuationRejection =
  | 'not_certified'
  | 'unmanaged'
  | 'workspace_omitted'
  | 'baka'
  | 'checklist'
  | 'schedule'
  | 'goal'
  | 'room'
  | 'saved_cell_state'
  | 'loaded_tools'
  | 'standalone_cell'
  | 'related_session'
  | 'archived'
  | 'unsupported_history'
  | 'uncertified_history';
export type AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentCodeDefinitionOutput_AgentCodeBackend =
  | {
      kind: 'lsp';
      server: string;
    }
  | {
      kind: 'indexed';
    };
export type AgentCodeHoverOutput_AgentCodeBackend =
  | {
      kind: 'lsp';
      server: string;
    }
  | {
      kind: 'indexed';
    };
export type AgentCodeReferencesOutput_AgentCodeBackend =
  | {
      kind: 'lsp';
      server: string;
    }
  | {
      kind: 'indexed';
    };
export type AgentCompactOutput_RunId = string;
export type AgentCompactOutput_AgentExecutionState =
  | {
      kind: 'admitted';
    }
  | {
      kind: 'running';
    }
  | {
      kind: 'waiting';
      waits: AgentCompactOutput_WaitReason[];
      authorityUnavailable: boolean;
    }
  | {
      kind: 'completed';
    }
  | {
      kind: 'failed';
      reason?: AgentCompactOutput_BlockerKind | null;
    }
  | {
      kind: 'cancelled';
    };
export type AgentCompactOutput_WaitReason =
  | {
      kind: 'cell';
      cell: AgentCompactOutput_CellId;
    }
  | {
      kind: 'external';
      task: AgentCompactOutput_ExternalTaskId;
    }
  | {
      kind: 'provider_backoff';
      attempt: AgentCompactOutput_ModelAttemptId;
    }
  | {
      kind: 'model';
      attempt: AgentCompactOutput_ModelAttemptId;
    }
  | {
      kind: 'approval';
      approval: AgentCompactOutput_ApprovalId;
    }
  | {
      kind: 'retry';
      attempt: AgentCompactOutput_ModelAttemptId;
    }
  | {
      kind: 'operation';
      tool: AgentCompactOutput_ToolKey;
    }
  | {
      kind: 'child';
      run: AgentCompactOutput_RunId;
    }
  | {
      kind: 'blocker';
      blocker: AgentCompactOutput_BlockerId;
    };
export type AgentCompactOutput_CellId = string;
export type AgentCompactOutput_ExternalTaskId = string;
export type AgentCompactOutput_ModelAttemptId = string;
export type AgentCompactOutput_ApprovalId = string;
export type AgentCompactOutput_BlockerId = string;
export type AgentCompactOutput_BlockerKind =
  | {
      kind: 'external_publication_unavailable';
      publication: AgentCompactOutput_ExternalPublicationId;
      diagnostic: string;
    }
  | {
      kind: 'external_publication_item';
      key: AgentCompactOutput_ExternalPublicationKey;
      reason: AgentCompactOutput_ExternalPublicationBlocker;
    }
  | {
      kind: 'current_authority_unavailable';
      stage: AgentCompactOutput_AuthorityStage;
      diagnostic: string;
    }
  | {
      kind: 'external_effect_unknown';
      task: AgentCompactOutput_ExternalTaskId;
      operation: string;
    }
  | {
      kind: 'operation_unknown';
      tool: AgentCompactOutput_ToolKey;
      reference: AgentCompactOutput_RecoveryRef;
    }
  | {
      kind: 'provider_effect_unknown';
      attempt: AgentCompactOutput_ModelAttemptId;
      call: string;
    }
  | {
      kind: 'original_admission_unknown';
      tool: AgentCompactOutput_ToolKey;
    }
  | {
      kind: 'code_cell_recovery_unavailable';
      cell: string;
    }
  | {
      kind: 'unsupported_protocol';
      protocol: string;
      version: number;
    }
  | {
      kind: 'tool_cleanup_unconfirmed';
      tool: AgentCompactOutput_ToolKey;
      diagnostic: string;
    }
  | {
      kind: 'model_cleanup_unconfirmed';
      attempt: AgentCompactOutput_ModelAttemptId;
      diagnostic: string;
    }
  | {
      kind: 'cleanup_unconfirmed';
      reference: AgentCompactOutput_RecoveryRef;
    }
  | {
      kind: 'resources_unavailable';
      tool: AgentCompactOutput_ToolKey;
    }
  | {
      kind: 'external_task_unobservable';
      descriptor: AgentCompactOutput_ContentRef;
    };
export type AgentCompactOutput_ExternalPublicationId = string;
export type AgentCompactOutput_ExternalPublicationBlocker =
  | 'unknown'
  | 'conflict'
  | 'unsupported'
  | 'failed'
  | 'not_attempted'
  | 'cleanup_unconfirmed';
export type AgentCompactOutput_AuthorityStage =
  | 'current_session'
  | 'workspace_scope'
  | 'tool_bindings'
  | 'backend_scope'
  | 'input_codec';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentCompactOutput_InstanceId = string[];
export type AgentCompactOutput_Transport = 'local' | 'remote';
export type AgentCompactOutput_RecoveryProtocol = 'journal_v1';
export type AgentCompactOutput_AgentCompactRejection =
  | 'busy'
  | 'closed'
  | 'archived'
  | 'backend_unavailable'
  | 'workspace_changed';
export type AgentCreateInput_AgentHomeRoomRef =
  | {
      kind: 'local';
      roomSessionId: string;
    }
  | {
      kind: 'joined';
      membershipId: string;
    };
export type AgentCreateInput_AgentSessionKind = 'agent' | 'room';
export type AgentCreateInput_AgentWorkMode = 'delegated' | 'direct';
export type AgentCreateInput_SpaceId = string;
export type AgentCreateInput_PackageRef = string;
export type AgentCreateInput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentCreateInput_ProviderRef;
    };
export type AgentCreateInput_ProviderRef = string;
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentCreateInput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentCreateInput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentCreateInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentCreateInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentCreateInput_AgentExecutorSelection;
    };
export type AgentCreateInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentCreateInput_ExecutorEffort = string;
export type AgentCreateInput_AgentWorkspaceSelection =
  | {
      kind: 'isolated_git';
      path: string;
    }
  | {
      kind: 'project';
      projectId: string;
      path: string;
    }
  | {
      kind: 'directory';
      path: string;
    }
  | {
      kind: 'session';
      sessionId: string;
    };
export type AgentCreateRoomInviteInput_AgentRoomInviteMode = 'collaborate' | 'chat_only';
export type AgentDeleteGitHubTokenOutput_AgentGitHubTokenSource =
  | 'manual'
  | 'env'
  | 'hosts_file'
  | 'netrc'
  | 'gh_cli';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentDeleteRoleOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentDeleteRoleOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentDeleteRoleOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentDeleteRoleOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentDeleteRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentDeleteRoleOutput_AgentExecutorSelection;
    };
export type AgentDeleteRoleOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentDeleteRoleOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentDeleteRoleOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentDeleteRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentDeleteRoleOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentDeleteRoleOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentDeleteRoleOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentDeleteRoleOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
export type AgentDeliverRootOperationInput_Action =
  | {
      kind: 'create';
      input: AgentDeliverRootOperationInput_AgentSessionCreateInput;
      managerSessionId?: string | null;
    }
  | {
      kind: 'work_binding';
      managerSessionId: string;
      workerSessionId: string;
      binding: AgentDeliverRootOperationInput_WorkBinding;
    }
  | {
      kind: 'work_interaction_support';
    }
  | {
      kind: 'work_update';
      update: AgentDeliverRootOperationInput_WorkUpdate;
    }
  | {
      kind: 'send';
      workerDelivery?: AgentDeliverRootOperationInput_WorkerDelivery | null;
      input: AgentDeliverRootOperationInput_AgentSessionSendInput;
      caller?: AgentDeliverRootOperationInput_ExecutionIdentity | null;
      attachments?: AgentDeliverRootOperationInput_CrossRootAttachment[];
    }
  | {
      kind: 'wake';
      sourceRoomId: string;
      sourceMessageId: string;
      targetSessionId: string;
      author: AgentDeliverRootOperationInput_AgentRoomAuthor;
      message: string;
      evidence: AgentDeliverRootOperationInput_AgentPublishedRoomEvidence[];
      contextEnvelope?: string | null;
      delivery?: AgentDeliverRootOperationInput_AgentSendDelivery | null;
      attachments?: AgentDeliverRootOperationInput_CrossRootAttachment[];
    }
  | {
      kind: 'complete';
      originalOpId: string;
      destination: AgentDeliverRootOperationInput_CompletionDestination;
      workerSessionId: string;
      messageId: string;
      status: AgentDeliverRootOperationInput_CompletionStatus;
      error?: string | null;
    };
export type AgentDeliverRootOperationInput_AgentSessionKind = 'agent' | 'room';
export type AgentDeliverRootOperationInput_AgentWorkMode = 'delegated' | 'direct';
export type AgentDeliverRootOperationInput_AgentSessionWorkspaceTarget =
  | {
      kind: 'same';
    }
  | {
      kind: 'worktree';
      path?: string | null;
    }
  | {
      kind: 'directory';
      path: string;
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'project';
      projectId: string;
      path: string;
    };
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentDeliverRootOperationInput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentDeliverRootOperationInput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentDeliverRootOperationInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentDeliverRootOperationInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentDeliverRootOperationInput_AgentExecutorSelection;
    };
export type AgentDeliverRootOperationInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentDeliverRootOperationInput_ExecutorEffort = string;
export type AgentDeliverRootOperationInput_WorkBinding =
  | {
      kind: 'delivery_support';
    }
  | {
      kind: 'bind';
    }
  | {
      kind: 'unbind';
      bindingId: string;
    }
  | {
      kind: 'mark_read';
      bindingId: string;
      run: AgentDeliverRootOperationInput_RunId;
    };
export type AgentDeliverRootOperationInput_RunId = string;
export type AgentDeliverRootOperationInput_WorkerOutcome =
  | {
      kind: 'deliver';
      text: string;
      row: AgentDeliverRootOperationInput_HistoryRowAddress;
      through: number;
    }
  | {
      kind: 'review';
      terminal: AgentDeliverRootOperationInput_Terminal;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentDeliverRootOperationInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentDeliverRootOperationInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentDeliverRootOperationInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentDeliverRootOperationInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentDeliverRootOperationInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentDeliverRootOperationInput_FactId = string;
export type AgentDeliverRootOperationInput_Terminal = 'completed' | 'failed' | 'cancelled';
export type AgentDeliverRootOperationInput_WorkInteraction = string | string[];
export type AgentDeliverRootOperationInput_AgentSendDelivery = 'steer' | 'queue';
export type AgentDeliverRootOperationInput_AgentSessionNotifyMode =
  | 'notify_caller'
  | 'deliver_to_user'
  | 'none';
export type AgentDeliverRootOperationInput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentDeliverRootOperationInput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentDeliverRootOperationInput_CompletionDestination =
  | {
      kind: 'room';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'session';
      sessionId: string;
    };
export type AgentDeliverRootOperationInput_CompletionStatus = 'completed' | 'failed' | 'cancelled';
export type AgentDismissBakaChoiceOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentDismissBakaChoiceOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
export type AgentExternalUsageLimitsOutput_UsageLimit =
  | {
      kind: 'window';
      label?: string | null;
      period?: AgentExternalUsageLimitsOutput_UsagePeriod | null;
      /**
       * Reset time in Unix seconds.
       */
      resetsAt?: number | null;
      usedPercent: number;
      quantity?: AgentExternalUsageLimitsOutput_UsageQuantity | null;
      /**
       * Display names of the models sharing this window; empty when it covers every model.
       */
      models?: string[];
    }
  | {
      kind: 'balance';
      label?: string | null;
      amount: number;
      unit?: string | null;
    }
  | {
      kind: 'unlimited';
      label?: string | null;
    }
  | {
      kind: 'disabled';
      label: string;
      period: AgentExternalUsageLimitsOutput_UsagePeriod;
    };
export type AgentExternalUsageLimitsOutput_UsagePeriod =
  | {
      kind: 'duration';
      seconds: number;
    }
  | {
      kind: 'monthly';
    };
export type AgentGitCompareInput_AgentGitCompareSpec =
  | {
      kind: 'branch';
      base: string;
    }
  | {
      kind: 'commit';
      oid: string;
    }
  | {
      kind: 'range';
      base: string;
      head: string;
    };
export type AgentGitCompareOutput_GitChangeKind =
  | 'added'
  | 'modified'
  | 'deleted'
  | 'type_changed'
  | 'conflicted';
export type AgentGitCompareDiffInput_AgentGitCompareSpec =
  | {
      kind: 'branch';
      base: string;
    }
  | {
      kind: 'commit';
      oid: string;
    }
  | {
      kind: 'range';
      base: string;
      head: string;
    };
export type AgentGithubPullRequestDetailOutput_AgentGitHubTokenSource =
  | 'manual'
  | 'env'
  | 'hosts_file'
  | 'netrc'
  | 'gh_cli';
export type AgentGithubPullRequestDetailOutput_AgentGitHubPullFileStatus =
  | 'added'
  | 'modified'
  | 'removed'
  | 'renamed'
  | 'copied'
  | 'changed';
export type AgentGithubPullRequestDetailOutput_AgentGitHubDiffSide = 'LEFT' | 'RIGHT';
export type AgentGithubPullRequestsInput_AgentGitHubPullStateFilter = 'open' | 'closed' | 'all';
export type AgentGithubPullRequestsOutput_AgentGitHubTokenSource =
  | 'manual'
  | 'env'
  | 'hosts_file'
  | 'netrc'
  | 'gh_cli';
export type AgentGithubSubmitReviewInput_AgentGitHubReviewEvent =
  | 'comment'
  | 'approve'
  | 'request_changes';
export type AgentGithubSubmitReviewInput_AgentGitHubDiffSide = 'LEFT' | 'RIGHT';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentHistoryCheckpointLoadReceiptInput_InstanceId = string[];
export type AgentHistoryCheckpointLoadReceiptInput_Transport = 'local' | 'remote';
export type AgentHistoryCheckpointLoadReceiptInput_RecoveryProtocol = 'journal_v1';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentHistoryCheckpointLoadReceiptOutput_InstanceId = string[];
export type AgentHistoryCheckpointLoadReceiptOutput_Transport = 'local' | 'remote';
export type AgentHistoryCheckpointLoadReceiptOutput_RecoveryProtocol = 'journal_v1';
/**
 * Unresolved and Unknown may advance to authoritative original evidence.
 * Returned and NotExecuted are immutable; handler errors are Returned too.
 */
export type AgentHistoryCheckpointLoadReceiptOutput_OperationOutcome =
  | {
      kind: 'unresolved';
    }
  | {
      kind: 'returned';
      result: AgentHistoryCheckpointLoadReceiptOutput_OperationResult;
    }
  | {
      kind: 'not_executed';
      proof: AgentHistoryCheckpointLoadReceiptOutput_NotExecutedProof;
    }
  | {
      kind: 'unknown';
      diagnostic: string;
    };
/**
 * A definite handler return. Failure does not imply absence of side effects.
 */
export type AgentHistoryCheckpointLoadReceiptOutput_OperationResult =
  | {
      kind: 'success';
      value: unknown;
    }
  | {
      kind: 'failure';
      diagnostic: string;
    };
/**
 * An observation of a provider fence, not a capability to create that fence.
 * Only the original provider may establish this proof before handler start.
 */
export type AgentHistoryCheckpointLoadReceiptOutput_NotExecutedProof = {
  kind: 'provider_prevented_before_start';
};
export type AgentHistoryCheckpointLoadReceiptOutput_OperationCleanup =
  | {
      kind: 'unconfirmed';
    }
  | {
      kind: 'confirmed';
    }
  | {
      kind: 'failed';
      diagnostic: string;
    };
export type AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointLoadState =
  | {
      kind: 'preparing';
    }
  | {
      kind: 'ready';
      sessionIds: string[];
      workspace?: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceSnapshot | null;
    }
  | {
      kind: 'unavailable';
    };
export type AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentHistoryImagesInput_HistoryRowAddress = Runtime.HistoryRowAddress;
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentHistoryRequestContextInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentHistoryRequestContextInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentHistoryRequestContextInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentHistoryRequestContextInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentHistoryRequestContextInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentHistoryRequestContextInput_FactId = string;
export type AgentHistoryRequestContextInput_RunId = string;
export type AgentHistoryRequestContextInput_ModelAttemptId = string;
export type AgentHistoryRequestContextInput_AgentHistoryRequestContextSection =
  | 'overview'
  | 'messages'
  | 'tools';
export type AgentHistoryRequestContextOutput_AgentHistoryRequestContextFidelity =
  | 'exact'
  | 'reconstructed';
export type AgentHistoryRequestContextOutput_StepId = string;
export type AgentHistoryRequestContextOutput_ModelAttemptId = string;
export type AgentHistoryRequestContextOutput_ModelPurpose = 'main' | 'summary';
export type AgentHistoryRequestContextOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
export type AgentHistoryRequestContextOutput_AgentHistoryRequestSystemBlockKind =
  | 'base_instructions'
  | 'global_instructions'
  | 'workspace_instructions'
  | 'skills'
  | 'role'
  | 'session_instructions'
  | 'available_roles'
  | 'dynamic_context'
  | 'other';
export type AgentHistoryRequestContextOutput_UsageOutcome =
  | ('success' | 'error' | 'aborted')
  | 'unknown';
export type AgentHistoryRequestContextOutput_AgentHistoryRequestContextRole =
  | 'system'
  | 'user'
  | 'assistant'
  | 'tool';
export type AgentHistoryRequestContextOutput_AgentHistoryRequestContextPart =
  | {
      kind: 'text';
      text: string;
      truncated?: boolean;
      totalBytes: number;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'reasoning';
      text?: string | null;
      truncated?: boolean;
      totalBytes: number;
      opaque?: AgentHistoryRequestContextOutput_AgentHistoryRequestOpaqueMetadata | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'opaque_compaction';
      metadata: AgentHistoryRequestContextOutput_AgentHistoryRequestOpaqueMetadata;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'media';
      media: AgentHistoryRequestContextOutput_AgentHistoryRequestMediaDescriptor;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'tool_call';
      toolCallId: string;
      toolName: string;
      input: string;
      inputIsJson?: boolean;
      inputTruncated?: boolean;
      inputTotalBytes: number;
      providerExecuted?: boolean | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'tool_result';
      toolCallId: string;
      toolName: string;
      isError?: boolean;
      isNotification?: boolean;
      parts: AgentHistoryRequestContextOutput_AgentHistoryRequestContextToolOutputPart[];
      [k: string]: unknown | undefined;
    };
export type AgentHistoryRequestContextOutput_AgentHistoryRequestMediaRef =
  | {
      kind: 'content';
      digest: string;
      bytes: number;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'attachment';
      id: string;
      [k: string]: unknown | undefined;
    };
export type AgentHistoryRequestContextOutput_AgentHistoryRequestContextToolOutputPart =
  | {
      kind: 'text';
      text: string;
      truncated?: boolean;
      totalBytes: number;
      isJson?: boolean;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'media';
      media: AgentHistoryRequestContextOutput_AgentHistoryRequestMediaDescriptor;
      [k: string]: unknown | undefined;
    };
export type AgentHistoryRequestsInput_HistoryRowAddress = Runtime.HistoryRowAddress;
export type AgentHistoryRequestsOutput_StepId = string;
export type AgentHistoryRequestsOutput_ModelAttemptId = string;
export type AgentHistoryRequestsOutput_ModelPurpose = 'main' | 'summary';
export type AgentHistoryRequestsOutput_UsageOutcome = ('success' | 'error' | 'aborted') | 'unknown';
export type AgentHistoryRequestsOutput_AgentHistoryRequestRetry =
  | {
      kind: 'scheduled';
      at: number;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'started';
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'cancelled';
      [k: string]: unknown | undefined;
    };
/**
 * A macOS privacy grant (TCC) that the Host process itself needs before native
 * Computer Use can run. This is operating-system state the user changes in
 * System Settings, not a Maka grant; the Host observes it and commits the outcome.
 */
export type AgentHostPermissionsOutput_SystemPermissionGrant = 'accessibility' | 'screen_recording';
/**
 * Effective in the resident Host, missing, or granted to a fresh process only.
 */
export type AgentHostPermissionsOutput_HostPermissionState =
  | 'missing'
  | 'effective'
  | 'pendingHost';
export type AgentJoinedRoomsOutput_AgentRoomParticipantActivity = 'idle' | 'working' | 'waiting';
export type AgentJoinedRoomsOutput_AgentRoomInviteMode = 'collaborate' | 'chat_only';
/**
 * A file selected for reading. Only workspace paths are accepted by editing APIs.
 */
export type AgentListDirectoryInput_FileReadPath =
  | AgentListDirectoryInput_WorkspacePath
  | {
      absolute: string;
    };
export type AgentListDirectoryInput_AgentDirectoryListCursor =
  | {
      kind: 'workspace';
      directoryIdentity: string;
      isDirectory: boolean;
      after: AgentListDirectoryInput_WorkspacePath;
    }
  | {
      kind: 'external';
      directoryIdentity: string;
      isDirectory: boolean;
      after: string;
    };
/**
 * A file selected for reading. Only workspace paths are accepted by editing APIs.
 */
export type AgentListDirectoryOutput_FileReadPath =
  | AgentListDirectoryOutput_WorkspacePath
  | {
      absolute: string;
    };
export type AgentListDirectoryOutput_AgentFileKind = 'file' | 'directory' | 'symlink' | 'other';
export type AgentListDirectoryOutput_AgentDirectoryListCursor =
  | {
      kind: 'workspace';
      directoryIdentity: string;
      isDirectory: boolean;
      after: AgentListDirectoryOutput_WorkspacePath;
    }
  | {
      kind: 'external';
      directoryIdentity: string;
      isDirectory: boolean;
      after: string;
    };
export type AgentListRootSessionsInput_AgentSessionKind = 'agent' | 'room';
export type AgentListRootSessionsInput_AgentSessionToolScope = ('all' | 'archived') | 'children';
export type AgentListRootSessionsInput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
export type AgentListRootSessionsOutput_AgentSessionKind = 'agent' | 'room';
export type AgentListRootSessionsOutput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentListRootSessionsOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentListRootSessionsOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentListRootSessionsOutput_AgentExecutorSelection;
    };
export type AgentListRootSessionsOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentListRootSessionsOutput_ExecutorEffort = string;
export type AgentListRootSessionsOutput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
export type AgentLoadHistoryCheckpointOutput_AgentCheckpointLoadState =
  | {
      kind: 'preparing';
    }
  | {
      kind: 'ready';
      sessionIds: string[];
      workspace?: AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceSnapshot | null;
    }
  | {
      kind: 'unavailable';
    };
export type AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentLoadedHistoryCheckpointArtifactInput_RunId = string;
export type AgentLoadedHistoryCheckpointArtifactsInput_RunId = string;
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentLoadedHistoryCheckpointAttachmentImageInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentLoadedHistoryCheckpointAttachmentImageInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentLoadedHistoryCheckpointAttachmentImageInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentLoadedHistoryCheckpointAttachmentImageInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentLoadedHistoryCheckpointAttachmentImageInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentLoadedHistoryCheckpointAttachmentImageInput_FactId = string;
export type AgentLoadedHistoryCheckpointAttachmentImageInput_RunId = string;
/**
 * Row reveals an exact field; Before/After continue at byte boundaries and
 * Event addresses the raw event log. Returned chunks retain ascending presentation
 * order, including a reverse window.
 */
export type AgentLoadedHistoryCheckpointHistoryInput_HistoryPosition =
  | {
      kind: 'start';
    }
  | {
      kind: 'tail';
    }
  | {
      kind: 'message';
      messageId: string;
    }
  | {
      kind: 'before_message';
      messageId: string;
    }
  | {
      kind: 'after_message';
      messageId: string;
    }
  | {
      kind: 'around_message';
      messageId: string;
    }
  | {
      kind: 'row';
      position: AgentLoadedHistoryCheckpointHistoryInput_HistoryRowAddress;
      field: AgentLoadedHistoryCheckpointHistoryInput_HistoryField;
    }
  | {
      kind: 'row_end';
      position: AgentLoadedHistoryCheckpointHistoryInput_HistoryRowAddress;
      field: AgentLoadedHistoryCheckpointHistoryInput_HistoryField;
    }
  | {
      kind: 'before';
      cursor: AgentLoadedHistoryCheckpointHistoryInput_Cursor;
    }
  | {
      kind: 'after';
      cursor: AgentLoadedHistoryCheckpointHistoryInput_Cursor;
    }
  | {
      kind: 'event';
      sequence: number;
    }
  | {
      kind: 'after_event';
      sequence: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentLoadedHistoryCheckpointHistoryInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentLoadedHistoryCheckpointHistoryInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentLoadedHistoryCheckpointHistoryInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentLoadedHistoryCheckpointHistoryInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentLoadedHistoryCheckpointHistoryInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentLoadedHistoryCheckpointHistoryInput_FactId = string;
export type AgentLoadedHistoryCheckpointHistoryInput_RunId = string;
/**
 * A readable field in a conversation window, in presentation order.
 */
export type AgentLoadedHistoryCheckpointHistoryInput_HistoryField = 'thinking' | 'body';
/**
 * Tool output is available through source reads in both views. Conversation
 * windows carry tool metadata only, keeping large results out of chat paging.
 */
export type AgentLoadedHistoryCheckpointHistoryInput_HistoryView =
  | ('text' | 'conversation')
  | 'chat'
  | 'turn'
  | 'steps';
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentLoadedHistoryCheckpointSourceInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentLoadedHistoryCheckpointSourceInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentLoadedHistoryCheckpointSourceInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentLoadedHistoryCheckpointSourceInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentLoadedHistoryCheckpointSourceInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentLoadedHistoryCheckpointSourceInput_FactId = string;
export type AgentLoadedHistoryCheckpointSourceInput_RunId = string;
/**
 * An explicitly selected canonical transcript field, never an execution grant.
 */
export type AgentLoadedHistoryCheckpointSourceInput_SourceField =
  | ('body' | 'thinking' | 'tool_name' | 'failure_message' | 'error_class' | 'arguments' | 'result')
  | 'receipt'
  | 'provider_metadata'
  | 'original';
/**
 * A structural selector into an original JSON field. Keys and array indices
 * remain distinct; neither locates a filesystem resource nor grants access.
 */
export type AgentLoadedHistoryCheckpointSourceInput_HistorySourceSegment = string | number;
export type AgentLoadedHistoryCheckpointSourceInput_SourcePosition =
  | {
      kind: 'start';
    }
  | {
      kind: 'tail';
    }
  | {
      kind: 'before';
      offset: number;
    }
  | {
      kind: 'after';
      offset: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentLoadedHistoryCheckpointToolImageInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentLoadedHistoryCheckpointToolImageInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentLoadedHistoryCheckpointToolImageInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentLoadedHistoryCheckpointToolImageInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentLoadedHistoryCheckpointToolImageInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentLoadedHistoryCheckpointToolImageInput_FactId = string;
export type AgentLoadedHistoryCheckpointToolImageInput_RunId = string;
export type AgentLoadedMemoriesOutput_LoadedMemoryKind = 'pinned' | 'active';
export type AgentManageMemoryInput_ManageMemoryAction = 'add' | 'update' | 'delete' | 'list';
export type AgentManageMemoryOutput_MemorySource = 'user' | 'baka';
export type AgentManageMemoryListOutput_MemorySource = 'user' | 'baka';
export type AgentMarkBakaReadOutput_RunId = string;
export type AgentMarkBakaReadOutput_CallSpeaker = 'user' | 'baka';
export type AgentMarkBakaReadOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentMarkBakaReadOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
/**
 * Selection cardinality for an inline Baka decision prompt.
 */
export type AgentMarkBakaReadOutput_AgentBakaChoiceMode = 'single' | 'multi';
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentMarkBakaReadOutput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentMarkBakaReadOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentMarkBakaReadOutput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentMarkBakaReadOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentMarkBakaReadOutput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentMarkBakaReadOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentMemoriesInput_MemoriesFilter = 'all' | 'pinned';
export type AgentMemoriesOutput_MemorySource = 'user' | 'baka';
export type AgentMemoryOutput_MemorySource = 'user' | 'baka';
export type AgentOpenBakaOutput_AgentBakaRejection =
  | 'disabled'
  | 'creation_rejected'
  | 'no_workspace';
export type AgentPredictNextMessageInput_AgentPredictionTrigger = 'live' | 'catch_up';
export type AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentPreviewRoomInviteOutput_AgentRoomInviteMode = 'collaborate' | 'chat_only';
/**
 * A workspace file, Host-local external file, or session attachment selected for read-only preview.
 */
export type AgentPreviewSpreadsheetInput_AgentFileReadTarget =
  | AgentPreviewSpreadsheetInput_WorkspacePath
  | {
      absolute: string;
    }
  | {
      attachment: AgentPreviewSpreadsheetInput_AgentAttachmentImageSource;
    };
export type AgentPreviewSpreadsheetInput_AgentAttachmentImageSource =
  | {
      kind: 'artifact';
      id: string;
    }
  | {
      kind: 'room';
      messageId: string;
      attachmentIndex: number;
    }
  | {
      kind: 'room_avatar';
      avatarId: string;
    }
  | {
      kind: 'uploaded';
      id: string;
    }
  | {
      kind: 'history';
      through: number;
      position: AgentPreviewSpreadsheetInput_HistoryRowAddress;
      attachmentIndex: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentPreviewSpreadsheetInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentPreviewSpreadsheetInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentPreviewSpreadsheetInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentPreviewSpreadsheetInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentPreviewSpreadsheetInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentPreviewSpreadsheetInput_FactId = string;
export type AgentPreviewSpreadsheetInput_RunId = string;
export type AgentPreviewSpreadsheetOutput_AgentSpreadsheetInvalidReason =
  | 'corrupted'
  | 'password_protected'
  | 'unsafe_archive'
  | 'unsupported_format';
export type AgentPreviewSpreadsheetOutput_AgentFileKind =
  | 'file'
  | 'directory'
  | 'symlink'
  | 'other';
export type AgentPublishCheckpointInput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentPublishCheckpointOutput_AgentHistoryCheckpointState =
  | {
      kind: 'capturing';
    }
  | {
      kind: 'prepared';
    }
  | {
      kind: 'published';
      head: AgentPublishCheckpointOutput_AgentHistoryCheckpointHead;
    }
  | {
      kind: 'conflict';
      actual?: string | null;
    }
  | {
      kind: 'interrupted';
    }
  | {
      kind: 'unavailable';
    };
export type AgentPublishCheckpointOutput_AgentCheckpointContinuation =
  | {
      kind: 'ordinary_native_v1';
    }
  | {
      kind: 'unavailable';
      reason: AgentPublishCheckpointOutput_AgentCheckpointContinuationRejection;
    };
export type AgentPublishCheckpointOutput_AgentCheckpointContinuationRejection =
  | 'not_certified'
  | 'unmanaged'
  | 'workspace_omitted'
  | 'baka'
  | 'checklist'
  | 'schedule'
  | 'goal'
  | 'room'
  | 'saved_cell_state'
  | 'loaded_tools'
  | 'standalone_cell'
  | 'related_session'
  | 'archived'
  | 'unsupported_history'
  | 'uncertified_history';
export type AgentPublishCheckpointOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentPublishCheckpointOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentQuickToolsApplyResultInput_QuickToolsSettingsAnswer =
  | {
      status: 'applied';
      revision: number;
      settings: AgentQuickToolsApplyResultInput_QuickToolsPreferences;
      changes: AgentQuickToolsApplyResultInput_QuickToolsPreferenceChange[];
    }
  | {
      status: 'conflict';
      expectedRevision: number;
      actualRevision: number;
      settings: AgentQuickToolsApplyResultInput_QuickToolsPreferences;
      conflictingFields?: string[];
    }
  | {
      status: 'shortcut_failed';
      revision: number;
      settings: AgentQuickToolsApplyResultInput_QuickToolsPreferences;
      failures: AgentQuickToolsApplyResultInput_QuickToolsShortcutFailure[];
    }
  | {
      status: 'failed';
      message: string;
    };
export type AgentQuickToolsApplyResultInput_ClipboardHistoryLimit = 20 | 50 | 100 | 200;
export type AgentQuickToolsApplyResultInput_ScreenshotInkColor =
  | '#FF3B30'
  | '#FFCC00'
  | '#34C759'
  | '#2A8FFF'
  | '#FFFFFF'
  | '#1C1C1E';
export type AgentQuickToolsApplyResultInput_ScreenshotInkSize = 'small' | 'medium' | 'large';
export type AgentQuickToolsApplyResultInput_QuickToolsShortcutFailureReason =
  | 'taken_by_another_app'
  | 'registration_failed';
export type AgentQuickToolsConnectInput_QuickToolsPlatform = 'macos' | 'windows' | 'linux';
export type AgentQuickToolsConnectInput_ClipboardHistoryLimit = 20 | 50 | 100 | 200;
export type AgentQuickToolsConnectInput_ScreenshotInkColor =
  | '#FF3B30'
  | '#FFCC00'
  | '#34C759'
  | '#2A8FFF'
  | '#FFFFFF'
  | '#1C1C1E';
export type AgentQuickToolsConnectInput_ScreenshotInkSize = 'small' | 'medium' | 'large';
export type AgentQuickToolsConnectOutput_ClipboardHistoryLimit = 20 | 50 | 100 | 200;
export type AgentQuickToolsConnectOutput_ScreenshotInkColor =
  | '#FF3B30'
  | '#FFCC00'
  | '#34C759'
  | '#2A8FFF'
  | '#FFFFFF'
  | '#1C1C1E';
export type AgentQuickToolsConnectOutput_ScreenshotInkSize = 'small' | 'medium' | 'large';
export type AgentQuickToolsSyncInput_QuickToolsPlatform = 'macos' | 'windows' | 'linux';
export type AgentQuickToolsSyncInput_ClipboardHistoryLimit = 20 | 50 | 100 | 200;
export type AgentQuickToolsSyncInput_ScreenshotInkColor =
  | '#FF3B30'
  | '#FFCC00'
  | '#34C759'
  | '#2A8FFF'
  | '#FFFFFF'
  | '#1C1C1E';
export type AgentQuickToolsSyncInput_ScreenshotInkSize = 'small' | 'medium' | 'large';
/**
 * A workspace file, Host-local external file, or session attachment selected for read-only preview.
 */
export type AgentReadDocxPreviewInput_AgentFileReadTarget =
  | AgentReadDocxPreviewInput_WorkspacePath
  | {
      absolute: string;
    }
  | {
      attachment: AgentReadDocxPreviewInput_AgentAttachmentImageSource;
    };
export type AgentReadDocxPreviewInput_AgentAttachmentImageSource =
  | {
      kind: 'artifact';
      id: string;
    }
  | {
      kind: 'room';
      messageId: string;
      attachmentIndex: number;
    }
  | {
      kind: 'room_avatar';
      avatarId: string;
    }
  | {
      kind: 'uploaded';
      id: string;
    }
  | {
      kind: 'history';
      through: number;
      position: AgentReadDocxPreviewInput_HistoryRowAddress;
      attachmentIndex: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentReadDocxPreviewInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentReadDocxPreviewInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentReadDocxPreviewInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentReadDocxPreviewInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentReadDocxPreviewInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentReadDocxPreviewInput_FactId = string;
export type AgentReadDocxPreviewInput_RunId = string;
export type AgentReadDocxPreviewOutput_AgentFileKind = 'file' | 'directory' | 'symlink' | 'other';
/**
 * Reason a `.docx` archive could not be extracted for preview.
 */
export type AgentReadDocxPreviewOutput_AgentDocxInvalidReason =
  | 'corrupt_archive'
  | 'missing_document'
  | 'malformed_xml'
  | 'xml_too_large';
/**
 * A workspace file, Host-local external file, or session attachment selected for read-only preview.
 */
export type AgentReadFileInput_AgentFileReadTarget =
  | AgentReadFileInput_WorkspacePath
  | {
      absolute: string;
    }
  | {
      attachment: AgentReadFileInput_AgentAttachmentImageSource;
    };
export type AgentReadFileInput_AgentAttachmentImageSource =
  | {
      kind: 'artifact';
      id: string;
    }
  | {
      kind: 'room';
      messageId: string;
      attachmentIndex: number;
    }
  | {
      kind: 'room_avatar';
      avatarId: string;
    }
  | {
      kind: 'uploaded';
      id: string;
    }
  | {
      kind: 'history';
      through: number;
      position: AgentReadFileInput_HistoryRowAddress;
      attachmentIndex: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentReadFileInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentReadFileInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentReadFileInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentReadFileInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentReadFileInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentReadFileInput_FactId = string;
export type AgentReadFileInput_RunId = string;
/**
 * All parts are subscription items; only End admits a complete preview.
 * Offsets and byte counts refer to original bytes, not Base64 or UTF-16 lengths.
 */
export type AgentReadFileOutput_AgentFileReadPart =
  | {
      kind: 'begin';
      version: string;
      digest: string;
      bytes: number;
      content: AgentReadFileOutput_AgentFileContent;
    }
  | {
      kind: 'chunk';
      offset: number;
      data: string;
    }
  | {
      kind: 'end';
      version: string;
      digest: string;
      bytes: number;
    }
  | {
      kind: 'absent';
    }
  | {
      kind: 'changed';
    }
  | {
      kind: 'binary';
      bytes: number;
    }
  | {
      kind: 'unsupported';
      fileKind: AgentReadFileOutput_AgentFileKind;
    };
export type AgentReadFileOutput_AgentFileContent =
  | {
      kind: 'text';
    }
  | {
      kind: 'image';
      mimeType: string;
    };
export type AgentReadFileOutput_AgentFileKind = 'file' | 'directory' | 'symlink' | 'other';
/**
 * A workspace file, Host-local external file, or session attachment selected for read-only preview.
 */
export type AgentReadFileRangeInput_AgentFileReadTarget =
  | AgentReadFileRangeInput_WorkspacePath
  | {
      absolute: string;
    }
  | {
      attachment: AgentReadFileRangeInput_AgentAttachmentImageSource;
    };
export type AgentReadFileRangeInput_AgentAttachmentImageSource =
  | {
      kind: 'artifact';
      id: string;
    }
  | {
      kind: 'room';
      messageId: string;
      attachmentIndex: number;
    }
  | {
      kind: 'room_avatar';
      avatarId: string;
    }
  | {
      kind: 'uploaded';
      id: string;
    }
  | {
      kind: 'history';
      through: number;
      position: AgentReadFileRangeInput_HistoryRowAddress;
      attachmentIndex: number;
    };
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentReadFileRangeInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentReadFileRangeInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentReadFileRangeInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentReadFileRangeInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentReadFileRangeInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentReadFileRangeInput_FactId = string;
export type AgentReadFileRangeInput_RunId = string;
export type AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointFrame =
  | {
      kind: 'checkpoint';
      head: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointHead;
      history: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointSnapshot;
      workspace?: AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceSnapshot | null;
    }
  | {
      kind: 'chunk';
      offset: number;
      data: string;
    }
  | {
      kind: 'end';
      digest: string;
      bytes: number;
    };
export type AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
/**
 * All parts are subscription items; only End admits a complete preview.
 * Offsets and byte counts refer to original bytes, not Base64 or UTF-16 lengths.
 */
export type AgentReadRemoteImageOutput_AgentFileReadPart =
  | {
      kind: 'begin';
      version: string;
      digest: string;
      bytes: number;
      content: AgentReadRemoteImageOutput_AgentFileContent;
    }
  | {
      kind: 'chunk';
      offset: number;
      data: string;
    }
  | {
      kind: 'end';
      version: string;
      digest: string;
      bytes: number;
    }
  | {
      kind: 'absent';
    }
  | {
      kind: 'changed';
    }
  | {
      kind: 'binary';
      bytes: number;
    }
  | {
      kind: 'unsupported';
      fileKind: AgentReadRemoteImageOutput_AgentFileKind;
    };
export type AgentReadRemoteImageOutput_AgentFileContent =
  | {
      kind: 'text';
    }
  | {
      kind: 'image';
      mimeType: string;
    };
export type AgentReadRemoteImageOutput_AgentFileKind = 'file' | 'directory' | 'symlink' | 'other';
export type AgentRealtimeCallInput_RealtimeCallMode = 'realtime' | 'cascade';
export type AgentRealtimeCallInput_RealtimeProtocol =
  | 'openai_live'
  | 'openai_realtime'
  | 'gemini_live'
  | 'minicpm';
export type AgentRealtimeCallOutput_Output =
  | {
      Fc: {
        generation: number;
        unit: number;
        [k: string]: unknown | undefined;
      };
    }
  | {
      Stream: string;
    };
export type AgentRealtimeCallOutput_FcTurnState = 'speaking' | 'turn_ended' | 'listening';
export type AgentRealtimePushInput_RealtimeCommand =
  | {
      kind: 'media';
      audio: string;
      jpeg?: string | null;
      force_listen: boolean;
    }
  | {
      kind: 'playout';
      report: AgentRealtimePushInput_Playout;
    }
  | {
      kind: 'userEndpoint';
      through_ms: number;
    }
  | {
      kind: 'userSpeechStarted';
      turnId: number;
    }
  | {
      kind: 'userSpeechAudio';
      turnId: number;
      audio: string;
    }
  | {
      kind: 'userSpeechFailed';
      turnId: number;
      reason: string;
    }
  | {
      kind: 'userUtterance';
      text: string;
      startMs: number;
    }
  | {
      kind: 'cancelSpeech';
    }
  | {
      kind: 'text';
      text: string;
    }
  | {
      kind: 'interrupt';
    }
  | {
      kind: 'stopActions';
    }
  | {
      kind: 'hangup';
    };
export type AgentRealtimePushInput_Output =
  | {
      Fc: {
        generation: number;
        unit: number;
        [k: string]: unknown | undefined;
      };
    }
  | {
      Stream: string;
    };
export type AgentRealtimePushInput_Playback = 'Progress' | 'Complete' | 'Interrupted';
export type AgentRequestSystemPermissionOutput_AgentSystemPermissionOutcome =
  | {
      kind: 'system_permission_granted';
      committedAt: number;
    }
  | {
      kind: 'closure';
      reason: AgentRequestSystemPermissionOutput_ClosureReason;
      committedAt: number;
    };
export type AgentRequestSystemPermissionOutput_ClosureReason =
  | 'steered'
  | 'run_stopped'
  | 'run_terminal'
  | 'producer_cancelled'
  | 'timed_out'
  | 'host_restarted'
  | 'provider_disconnected';
/**
 * A macOS privacy grant (TCC) that the Host process itself needs before native
 * Computer Use can run. This is operating-system state the user changes in
 * System Settings, not a Maka grant; the Host observes it and commits the outcome.
 */
export type AgentRequestSystemPermissionOutput_SystemPermissionGrant =
  | 'accessibility'
  | 'screen_recording';
/**
 * A file selected for reading. Only workspace paths are accepted by editing APIs.
 */
export type AgentResolveRevealTargetInput_FileReadPath =
  | AgentResolveRevealTargetInput_WorkspacePath
  | {
      absolute: string;
    };
export type AgentRespondBakaChoiceOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentRespondBakaChoiceOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
export type AgentRespondBakaChoiceOutput_AgentSendRejection =
  | 'model_unavailable'
  | 'workspace_unavailable'
  | 'mcp_trust_required'
  | 'skills_unavailable'
  | 'turn_stopped'
  | 'original_operation_unsettled';
export type AgentRestoreSessionCheckpointInput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentRestoreSessionCheckpointInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentRestoreSessionCheckpointInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentRestoreSessionCheckpointInput_AgentExecutorSelection;
    };
export type AgentRestoreSessionCheckpointInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentRestoreSessionCheckpointInput_ExecutorEffort = string;
export type AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentRoleOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentRoleOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentRoleOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentRoleOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentRoleOutput_AgentExecutorSelection;
    };
export type AgentRoleOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentRoleOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentRoleOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentRoleOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentRoleOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentRoleOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentRoleOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentRolesOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentRolesOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentRolesOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentRolesOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentRolesOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentRolesOutput_AgentExecutorSelection;
    };
export type AgentRolesOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentRolesOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentRolesOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentRolesOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentRolesOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentRolesOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentRolesOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentRolesOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
export type AgentRoomCoreOutput_SpaceId = string;
export type AgentRoomCoreOutput_PackageRef = string;
export type AgentRoomCoreOutput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentRoomCoreOutput_ProviderRef;
    };
export type AgentRoomCoreOutput_ProviderRef = string;
export type AgentRoomCoreOutput_MemberId = string;
export type AgentRoomCoreOutput_ActorId = string;
export type AgentRoomInvitesOutput_AgentRoomInviteMode = 'collaborate' | 'chat_only';
export type AgentRoomManageInput_AgentRoomManageAction =
  | {
      kind: 'read_core';
    }
  | {
      kind: 'preview_removal';
    }
  | {
      kind: 'set_layout';
      layout: AgentRoomManageInput_RoomLayout;
    }
  | {
      kind: 'attach_guest_agent';
      localSessionId: string;
      agentTitle?: string | null;
    }
  | {
      kind: 'detach_guest_agent';
      localSessionId: string;
    }
  | {
      kind: 'set_topic';
      topic: string;
    }
  | {
      kind: 'set_default_responder';
      memberSessionId?: string | null;
    }
  | {
      kind: 'set_muted';
      muted: boolean;
    }
  | {
      kind: 'add_members';
      memberSessionIds: string[];
    }
  | {
      kind: 'remove_members';
      memberSessionIds: string[];
    }
  | {
      kind: 'add_remote_member';
      rootId: string;
      sessionId: string;
      memberTitle?: string | null;
      rootName?: string | null;
    }
  | {
      kind: 'remove_remote_member';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'react';
      messageId: string;
      emoji: string;
      /**
       * Omit to toggle; true to add, false to remove.
       */
      add?: boolean | null;
    }
  | {
      kind: 'pin';
      messageId: string;
    }
  | {
      kind: 'unpin';
      messageId: string;
    }
  | {
      kind: 'edit_message';
      messageId: string;
      text: string;
    }
  | {
      kind: 'delete_message';
      messageId: string;
    }
  | {
      kind: 'rename_guest_member';
      membershipId: string;
      humanDisplayName?: string | null;
      agentTitle?: string | null;
    }
  | {
      kind: 'rename_member';
      rootId?: string | null;
      sessionId: string;
      displayName: string;
    }
  | {
      kind: 'set_member_avatar';
      target: AgentRoomManageInput_AgentRoomAvatarTarget;
      dataBase64: string;
    }
  | {
      kind: 'clear_member_avatar';
      target: AgentRoomManageInput_AgentRoomAvatarTarget;
    }
  | {
      kind: 'set_guest_agent';
      localSessionId?: string | null;
      agentTitle?: string | null;
    }
  | {
      kind: 'stop_message';
      messageId: string;
      memberSessionId?: string | null;
    };
export type AgentRoomManageInput_SpaceId = string;
export type AgentRoomManageInput_PackageRef = string;
export type AgentRoomManageInput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentRoomManageInput_ProviderRef;
    };
export type AgentRoomManageInput_ProviderRef = string;
export type AgentRoomManageInput_AgentRoomAvatarTarget =
  | {
      kind: 'owner';
    }
  | {
      kind: 'member';
      sessionId: string;
    }
  | {
      kind: 'remote_member';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
export type AgentRoomManageOutput_SpaceId = string;
export type AgentRoomManageOutput_PackageRef = string;
export type AgentRoomManageOutput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentRoomManageOutput_ProviderRef;
    };
export type AgentRoomManageOutput_ProviderRef = string;
export type AgentRoomManageOutput_MemberId = string;
export type AgentRoomManageOutput_ActorId = string;
export type AgentRoomManageOutput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentRoomManageOutput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentRoomManageOutput_RunId = string;
export type AgentRoomManageOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentRoomManageOutput_RoomDelivery =
  | {
      kind: 'accepted';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    }
  | {
      kind: 'remote_pending';
      rootId: string;
      sessionId: string;
      opId: string;
    };
export type AgentRoomManageOutput_AgentRoomActor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
/**
 * Derived execution outcome for a Room mention delivery.
 */
export type AgentRoomManageOutput_AgentRoomDeliveryState =
  | {
      kind: 'queued';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
    }
  | {
      kind: 'working';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'waiting';
      sessionId: string;
      messageId: string;
      pendingCount: number;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'replied';
      sessionId: string;
      messageId: string;
      replyMessageId: string;
    }
  | {
      kind: 'reacted';
      sessionId: string;
      messageId: string;
      emoji: string;
    }
  | {
      kind: 'silent';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'failed';
      sessionId: string;
      messageId: string;
      reason?: string | null;
    }
  | {
      kind: 'stopped';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    };
export type AgentRoomManageOutput_AgentRoomAvatarTarget =
  | {
      kind: 'owner';
    }
  | {
      kind: 'member';
      sessionId: string;
    }
  | {
      kind: 'remote_member';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
export type AgentRoomSearchOutput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentRoomSearchOutput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentRoomSearchOutput_RunId = string;
export type AgentRoomSearchOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentRoomSearchOutput_RoomDelivery =
  | {
      kind: 'accepted';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    }
  | {
      kind: 'remote_pending';
      rootId: string;
      sessionId: string;
      opId: string;
    };
export type AgentRoomSearchOutput_AgentRoomActor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
/**
 * Derived execution outcome for a Room mention delivery.
 */
export type AgentRoomSearchOutput_AgentRoomDeliveryState =
  | {
      kind: 'queued';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
    }
  | {
      kind: 'working';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'waiting';
      sessionId: string;
      messageId: string;
      pendingCount: number;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'replied';
      sessionId: string;
      messageId: string;
      replyMessageId: string;
    }
  | {
      kind: 'reacted';
      sessionId: string;
      messageId: string;
      emoji: string;
    }
  | {
      kind: 'silent';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'failed';
      sessionId: string;
      messageId: string;
      reason?: string | null;
    }
  | {
      kind: 'stopped';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    };
export type AgentRoomStateOutput_AgentRoomParticipantActivity = 'idle' | 'working' | 'waiting';
export type AgentRoomStateOutput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentRoomStateOutput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentRoomStateOutput_RunId = string;
export type AgentRoomStateOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentRoomStateOutput_RoomDelivery =
  | {
      kind: 'accepted';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    }
  | {
      kind: 'remote_pending';
      rootId: string;
      sessionId: string;
      opId: string;
    };
export type AgentRoomStateOutput_AgentRoomActor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
/**
 * Derived execution outcome for a Room mention delivery.
 */
export type AgentRoomStateOutput_AgentRoomDeliveryState =
  | {
      kind: 'queued';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
    }
  | {
      kind: 'working';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'waiting';
      sessionId: string;
      messageId: string;
      pendingCount: number;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'replied';
      sessionId: string;
      messageId: string;
      replyMessageId: string;
    }
  | {
      kind: 'reacted';
      sessionId: string;
      messageId: string;
      emoji: string;
    }
  | {
      kind: 'silent';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'failed';
      sessionId: string;
      messageId: string;
      reason?: string | null;
    }
  | {
      kind: 'stopped';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    };
export type AgentRoomStateOutput_SpaceId = string;
export type AgentRoomStateOutput_PackageRef = string;
export type AgentRoomStateOutput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentRoomStateOutput_ProviderRef;
    };
export type AgentRoomStateOutput_ProviderRef = string;
export type AgentSampleInput_AgentSampleRole = 'user' | 'assistant';
export type AgentSampleInput_AgentSampleThinking =
  | ('off' | 'minimal' | 'low' | 'medium' | 'high' | 'xhigh' | 'max' | 'ultra')
  | 'least';
export type AgentSampleOutput_ModelFinishReason = 'stop' | 'tool-calls' | 'length';
export type AgentSaveGitHubTokenOutput_AgentGitHubTokenSource =
  | 'manual'
  | 'env'
  | 'hosts_file'
  | 'netrc'
  | 'gh_cli';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentSaveRoleInput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentSaveRoleInput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentSaveRoleInput_AgentWorkspaceSelection =
  | {
      kind: 'isolated_git';
      path: string;
    }
  | {
      kind: 'project';
      projectId: string;
      path: string;
    }
  | {
      kind: 'directory';
      path: string;
    }
  | {
      kind: 'session';
      sessionId: string;
    };
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentSaveRoleInput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSaveRoleInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSaveRoleInput_AgentExecutorSelection;
    };
export type AgentSaveRoleInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSaveRoleInput_ExecutorEffort = string;
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentSaveRoleInput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentSaveRoleInput_RoleWorkspace = 'same' | 'worktree';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentSaveRoleOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentSaveRoleOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentSaveRoleOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentSaveRoleOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSaveRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSaveRoleOutput_AgentExecutorSelection;
    };
export type AgentSaveRoleOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSaveRoleOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSaveRoleOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSaveRoleOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSaveRoleOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentSaveRoleOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentSaveRoleOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentSaveRoleOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentSessionCheckpointRestoreReceiptInput_InstanceId = string[];
export type AgentSessionCheckpointRestoreReceiptInput_Transport = 'local' | 'remote';
export type AgentSessionCheckpointRestoreReceiptInput_RecoveryProtocol = 'journal_v1';
export type AgentSessionCheckpointRestoreReceiptInput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionCheckpointRestoreReceiptInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionCheckpointRestoreReceiptInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionCheckpointRestoreReceiptInput_AgentExecutorSelection;
    };
export type AgentSessionCheckpointRestoreReceiptInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionCheckpointRestoreReceiptInput_ExecutorEffort = string;
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentSessionCheckpointRestoreReceiptOutput_InstanceId = string[];
export type AgentSessionCheckpointRestoreReceiptOutput_Transport = 'local' | 'remote';
export type AgentSessionCheckpointRestoreReceiptOutput_RecoveryProtocol = 'journal_v1';
/**
 * Unresolved and Unknown may advance to authoritative original evidence.
 * Returned and NotExecuted are immutable; handler errors are Returned too.
 */
export type AgentSessionCheckpointRestoreReceiptOutput_OperationOutcome =
  | {
      kind: 'unresolved';
    }
  | {
      kind: 'returned';
      result: AgentSessionCheckpointRestoreReceiptOutput_OperationResult;
    }
  | {
      kind: 'not_executed';
      proof: AgentSessionCheckpointRestoreReceiptOutput_NotExecutedProof;
    }
  | {
      kind: 'unknown';
      diagnostic: string;
    };
/**
 * A definite handler return. Failure does not imply absence of side effects.
 */
export type AgentSessionCheckpointRestoreReceiptOutput_OperationResult =
  | {
      kind: 'success';
      value: unknown;
    }
  | {
      kind: 'failure';
      diagnostic: string;
    };
/**
 * An observation of a provider fence, not a capability to create that fence.
 * Only the original provider may establish this proof before handler start.
 */
export type AgentSessionCheckpointRestoreReceiptOutput_NotExecutedProof = {
  kind: 'provider_prevented_before_start';
};
export type AgentSessionCheckpointRestoreReceiptOutput_OperationCleanup =
  | {
      kind: 'unconfirmed';
    }
  | {
      kind: 'confirmed';
    }
  | {
      kind: 'failed';
      diagnostic: string;
    };
export type AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceConsistency =
  | 'caller_confirmed_quiescent'
  | 'unverified';
export type AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceWarning =
  'external_writers_not_fenced';
export type AgentSessionCreateInput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionCreateInput_AgentWorkMode = 'delegated' | 'direct';
export type AgentSessionCreateInput_AgentSessionWorkspaceTarget =
  | {
      kind: 'same';
    }
  | {
      kind: 'worktree';
      path?: string | null;
    }
  | {
      kind: 'directory';
      path: string;
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'project';
      projectId: string;
      path: string;
    };
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentSessionCreateInput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentSessionCreateInput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionCreateInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionCreateInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionCreateInput_AgentExecutorSelection;
    };
export type AgentSessionCreateInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionCreateInput_ExecutorEffort = string;
export type AgentSessionListInput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionListInput_AgentSessionToolScope = ('all' | 'archived') | 'children';
export type AgentSessionListInput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
export type AgentSessionListOutput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionListOutput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionListOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionListOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionListOutput_AgentExecutorSelection;
    };
export type AgentSessionListOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionListOutput_ExecutorEffort = string;
export type AgentSessionListOutput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
export type AgentSessionManageInput_AgentSessionManageAction =
  | {
      kind: 'create_room_invite';
      mode: AgentSessionManageInput_AgentRoomInviteMode;
      maxUses: number;
      expiresAtMs: number;
    }
  | {
      kind: 'revoke_room_invite';
      inviteId: string;
    }
  | {
      kind: 'leave_room';
    }
  | {
      kind: 'room_read_core';
    }
  | {
      kind: 'room_detach_guest_agent';
      localSessionId: string;
    }
  | {
      kind: 'join_room';
      uri: string;
      name: string;
      agentDisplayName?: string | null;
    }
  | {
      kind: 'update';
      title?: string | null;
      labels?: string[] | null;
      pinned?: boolean | null;
      expectedRevision?: number | null;
    }
  | {
      kind: 'set_system_prompt';
      /**
       * Conversation-specific instructions appended after workspace and role rules.
       * Pass null or an empty/whitespace string to clear.
       */
      prompt?: string | null;
      expectedRevision?: number | null;
    }
  | {
      kind: 'archive';
      expectedRevision?: number | null;
    }
  | {
      kind: 'restore';
      expectedRevision?: number | null;
    }
  | {
      kind: 'remove';
      expectedRevision?: number | null;
    }
  | {
      kind: 'edit_queue';
      edit: AgentSessionManageInput_AgentQueueAction;
      expectedRevision?: number | null;
    }
  | {
      kind: 'continue_run';
      model: AgentSessionManageInput_ModelSelection;
      thinkingLevel?: AgentSessionManageInput_ThinkingLevel | null;
      sourceRunId?: AgentSessionManageInput_RunId | null;
      sourceHighWater?: number | null;
    }
  | {
      kind: 'room_topic';
      topic: string;
    }
  | {
      kind: 'room_members';
      add?: string[];
      remove?: string[];
    }
  | {
      kind: 'room_react';
      messageId: string;
      emoji: string;
      /**
       * Omit to toggle; true to add, false to remove.
       */
      add?: boolean | null;
    }
  | {
      kind: 'room_pin';
      messageId: string;
      pinned: boolean;
    }
  | {
      kind: 'room_edit';
      messageId: string;
      text: string;
    }
  | {
      kind: 'room_delete';
      messageId: string;
    };
export type AgentSessionManageInput_AgentRoomInviteMode = 'collaborate' | 'chat_only';
export type AgentSessionManageInput_AgentQueueAction =
  | {
      kind: 'retract';
      messageId: string;
    }
  | {
      kind: 'promote';
      messageId: string;
    }
  | {
      kind: 'update';
      messageId: string;
      message: string;
    }
  | {
      kind: 'reorder';
      /**
       * @minItems 1
       */
      messageIds: [string, ...string[]];
    };
export type AgentSessionManageInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
export type AgentSessionManageInput_RunId = string;
export type AgentSessionManageOutput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionManageOutput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionManageOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionManageOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionManageOutput_AgentExecutorSelection;
    };
export type AgentSessionManageOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionManageOutput_ExecutorEffort = string;
export type AgentSessionManageOutput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
export type AgentSessionManageOutput_AgentQueueMutationResult =
  | {
      kind: 'committed';
      revision: number;
    }
  | {
      kind: 'revision_conflict';
      expected: number;
      actual: number;
    }
  | {
      kind: 'rejected';
      reason: AgentSessionManageOutput_AgentQueueRejection;
    };
export type AgentSessionManageOutput_AgentQueueRejection =
  | 'not_your_message'
  | 'closed'
  | 'missing'
  | 'in_flight'
  | 'invalid_edit'
  | 'execution_changed'
  | 'not_running';
export type AgentSessionManageOutput_RunId = string;
export type AgentSessionManageOutput_AgentExecutionState =
  | {
      kind: 'admitted';
    }
  | {
      kind: 'running';
    }
  | {
      kind: 'waiting';
      waits: AgentSessionManageOutput_WaitReason[];
      authorityUnavailable: boolean;
    }
  | {
      kind: 'completed';
    }
  | {
      kind: 'failed';
      reason?: AgentSessionManageOutput_BlockerKind | null;
    }
  | {
      kind: 'cancelled';
    };
export type AgentSessionManageOutput_WaitReason =
  | {
      kind: 'cell';
      cell: AgentSessionManageOutput_CellId;
    }
  | {
      kind: 'external';
      task: AgentSessionManageOutput_ExternalTaskId;
    }
  | {
      kind: 'provider_backoff';
      attempt: AgentSessionManageOutput_ModelAttemptId;
    }
  | {
      kind: 'model';
      attempt: AgentSessionManageOutput_ModelAttemptId;
    }
  | {
      kind: 'approval';
      approval: AgentSessionManageOutput_ApprovalId;
    }
  | {
      kind: 'retry';
      attempt: AgentSessionManageOutput_ModelAttemptId;
    }
  | {
      kind: 'operation';
      tool: AgentSessionManageOutput_ToolKey;
    }
  | {
      kind: 'child';
      run: AgentSessionManageOutput_RunId;
    }
  | {
      kind: 'blocker';
      blocker: AgentSessionManageOutput_BlockerId;
    };
export type AgentSessionManageOutput_CellId = string;
export type AgentSessionManageOutput_ExternalTaskId = string;
export type AgentSessionManageOutput_ModelAttemptId = string;
export type AgentSessionManageOutput_ApprovalId = string;
export type AgentSessionManageOutput_BlockerId = string;
export type AgentSessionManageOutput_BlockerKind =
  | {
      kind: 'external_publication_unavailable';
      publication: AgentSessionManageOutput_ExternalPublicationId;
      diagnostic: string;
    }
  | {
      kind: 'external_publication_item';
      key: AgentSessionManageOutput_ExternalPublicationKey;
      reason: AgentSessionManageOutput_ExternalPublicationBlocker;
    }
  | {
      kind: 'current_authority_unavailable';
      stage: AgentSessionManageOutput_AuthorityStage;
      diagnostic: string;
    }
  | {
      kind: 'external_effect_unknown';
      task: AgentSessionManageOutput_ExternalTaskId;
      operation: string;
    }
  | {
      kind: 'operation_unknown';
      tool: AgentSessionManageOutput_ToolKey;
      reference: AgentSessionManageOutput_RecoveryRef;
    }
  | {
      kind: 'provider_effect_unknown';
      attempt: AgentSessionManageOutput_ModelAttemptId;
      call: string;
    }
  | {
      kind: 'original_admission_unknown';
      tool: AgentSessionManageOutput_ToolKey;
    }
  | {
      kind: 'code_cell_recovery_unavailable';
      cell: string;
    }
  | {
      kind: 'unsupported_protocol';
      protocol: string;
      version: number;
    }
  | {
      kind: 'tool_cleanup_unconfirmed';
      tool: AgentSessionManageOutput_ToolKey;
      diagnostic: string;
    }
  | {
      kind: 'model_cleanup_unconfirmed';
      attempt: AgentSessionManageOutput_ModelAttemptId;
      diagnostic: string;
    }
  | {
      kind: 'cleanup_unconfirmed';
      reference: AgentSessionManageOutput_RecoveryRef;
    }
  | {
      kind: 'resources_unavailable';
      tool: AgentSessionManageOutput_ToolKey;
    }
  | {
      kind: 'external_task_unobservable';
      descriptor: AgentSessionManageOutput_ContentRef;
    };
export type AgentSessionManageOutput_ExternalPublicationId = string;
export type AgentSessionManageOutput_ExternalPublicationBlocker =
  | 'unknown'
  | 'conflict'
  | 'unsupported'
  | 'failed'
  | 'not_attempted'
  | 'cleanup_unconfirmed';
export type AgentSessionManageOutput_AuthorityStage =
  | 'current_session'
  | 'workspace_scope'
  | 'tool_bindings'
  | 'backend_scope'
  | 'input_codec';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type AgentSessionManageOutput_InstanceId = string[];
export type AgentSessionManageOutput_Transport = 'local' | 'remote';
export type AgentSessionManageOutput_RecoveryProtocol = 'journal_v1';
export type AgentSessionManageOutput_AgentContinuationRejection =
  | 'closed'
  | 'archived'
  | 'busy'
  | 'source_missing'
  | 'source_changed'
  | 'source_not_terminal'
  | 'already_continued'
  | 'workspace_changed'
  | 'safety_check_failed';
export type AgentSessionManageOutput_AgentRoomManageResult =
  | {
      kind: 'removal_preview';
      exclusiveSessionIds: string[];
      externalHumanCount: number;
    }
  | {
      kind: 'core';
      core: AgentSessionManageOutput_RoomCore;
    }
  | {
      kind: 'layout_updated';
      layout: AgentSessionManageOutput_RoomLayout;
    }
  | {
      kind: 'topic_updated';
      topic: string;
    }
  | {
      kind: 'default_responder_updated';
      defaultResponder?: string | null;
    }
  | {
      kind: 'muted_updated';
      muted: boolean;
    }
  | {
      kind: 'members_added';
      added: string[];
    }
  | {
      kind: 'members_removed';
      removed: string[];
      archived: string[];
      promoted: string[];
    }
  | {
      kind: 'reaction_updated';
      messageId: string;
      emoji: string;
      present: boolean;
    }
  | {
      kind: 'pin_updated';
      messageId: string;
      pinned: boolean;
    }
  | {
      kind: 'message_updated';
      message: AgentSessionManageOutput_AgentRoomMessage;
    }
  | {
      kind: 'guest_member_renamed';
      membershipId: string;
      humanDisplayName: string;
      agentTitle?: string | null;
    }
  | {
      kind: 'member_renamed';
      rootId?: string | null;
      sessionId: string;
      displayName?: string | null;
      title: string;
    }
  | {
      kind: 'member_avatar_updated';
      target: AgentSessionManageOutput_AgentRoomAvatarTarget;
      avatarId?: string | null;
    }
  | {
      kind: 'guest_agent_updated';
      membershipId: string;
      localSessionId?: string | null;
      agentTitle?: string | null;
    }
  | {
      kind: 'message_stopped';
      message: AgentSessionManageOutput_AgentRoomMessage;
      retracted: string[];
      stopped: string[];
      skippedShared: string[];
    };
export type AgentSessionManageOutput_SpaceId = string;
export type AgentSessionManageOutput_PackageRef = string;
export type AgentSessionManageOutput_AuthorityPlacement =
  | ('home' | 'peer')
  | {
      delegated: AgentSessionManageOutput_ProviderRef;
    };
export type AgentSessionManageOutput_ProviderRef = string;
export type AgentSessionManageOutput_MemberId = string;
export type AgentSessionManageOutput_ActorId = string;
export type AgentSessionManageOutput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentSessionManageOutput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentSessionManageOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentSessionManageOutput_RoomDelivery =
  | {
      kind: 'accepted';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    }
  | {
      kind: 'remote_pending';
      rootId: string;
      sessionId: string;
      opId: string;
    };
export type AgentSessionManageOutput_AgentRoomActor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
/**
 * Derived execution outcome for a Room mention delivery.
 */
export type AgentSessionManageOutput_AgentRoomDeliveryState =
  | {
      kind: 'queued';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
    }
  | {
      kind: 'working';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'waiting';
      sessionId: string;
      messageId: string;
      pendingCount: number;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'replied';
      sessionId: string;
      messageId: string;
      replyMessageId: string;
    }
  | {
      kind: 'reacted';
      sessionId: string;
      messageId: string;
      emoji: string;
    }
  | {
      kind: 'silent';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'failed';
      sessionId: string;
      messageId: string;
      reason?: string | null;
    }
  | {
      kind: 'stopped';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    };
export type AgentSessionManageOutput_AgentRoomAvatarTarget =
  | {
      kind: 'owner';
    }
  | {
      kind: 'member';
      sessionId: string;
    }
  | {
      kind: 'remote_member';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
export type AgentSessionManageOutput_AgentRejection =
  | 'role_not_found'
  | 'role_disabled'
  | 'role_invalid'
  | 'role_backend_unavailable'
  | 'role_thinking_level_unavailable'
  | 'permission_change_requires_user'
  | 'title_invalid'
  | 'labels_invalid'
  | 'tools_unavailable'
  | 'busy'
  | 'workspace_unavailable'
  | 'session_unavailable'
  | 'history_unavailable'
  | 'closed';
export type AgentSessionMetadataOutput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionReadInput_AgentSessionTranscriptView =
  | 'turns'
  | 'raw'
  | 'status_only'
  | 'source';
export type AgentSessionReadInput_AgentSessionWindowPosition = 'tail' | 'start';
export type AgentSessionReadInput_AgentRoomAnchorMode = 'at' | 'before' | 'after' | 'around';
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentSessionReadInput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentSessionReadInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentSessionReadInput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentSessionReadInput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentSessionReadInput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentSessionReadInput_FactId = string;
export type AgentSessionReadInput_RunId = string;
/**
 * A readable field in a conversation window, in presentation order.
 */
export type AgentSessionReadInput_HistoryField = 'thinking' | 'body';
export type AgentSessionReadOutput_AgentSessionKind = 'agent' | 'room';
export type AgentSessionReadOutput_AgentSessionActivity = 'idle' | 'working' | 'waiting';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionReadOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionReadOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionReadOutput_AgentExecutorSelection;
    };
export type AgentSessionReadOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionReadOutput_ExecutorEffort = string;
export type AgentSessionReadOutput_AgentWorkspaceAccess =
  | 'read_only'
  | 'workspace_write'
  | 'danger_full_access';
export type AgentSessionReadOutput_RunId = string;
export type AgentSessionReadOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentSessionReadOutput_InteractionRequest =
  | {
      kind: 'session_approval';
      toolUseId: string;
      basis: AgentSessionReadOutput_PermissionBasis;
      sessionId: string;
      requestId: string;
      answer: AgentSessionReadOutput_SessionApprovalAnswer;
    }
  | {
      kind: 'service_approval';
      toolUseId: string;
      toolName: string;
      service: string;
      method: string;
      binding: string;
      through: number;
    }
  | {
      kind: 'permissions';
      target: AgentSessionReadOutput_AuthorizationObligation;
      toolUseId: string | null;
      basis: AgentSessionReadOutput_PermissionBasis;
      request: AgentSessionReadOutput_PermissionRequest;
    }
  | {
      kind: 'question';
      toolUseId: string;
      questions: AgentSessionReadOutput_InteractionQuestion[];
    }
  | {
      kind: 'form';
      toolUseId: string;
      message: string;
      requester: AgentSessionReadOutput_FormRequester;
      fields: AgentSessionReadOutput_FormField[];
    }
  | {
      kind: 'client_capability';
      toolUseId: string;
      target: AgentSessionReadOutput_GrantTarget;
      /**
       * Agent-owned approvals expire with this original permission boundary.
       * Unbound capabilities are explicit; Agent-owned capabilities capture a full binding stamp.
       */
      basis?: AgentSessionReadOutput_PermissionBasis | null;
    }
  | {
      kind: 'historical';
      toolUseId: string;
      summary: string;
    }
  | {
      kind: 'system_permission';
      toolUseId: string;
      /**
       * Distinct missing grants.
       *
       * @minItems 1
       */
      grants: [
        AgentSessionReadOutput_SystemPermissionGrant,
        ...AgentSessionReadOutput_SystemPermissionGrant[],
      ];
      /**
       * The application name the operating system lists in its settings.
       */
      application: string;
      applicationLocation?: AgentSessionReadOutput_SystemPermissionApplicationLocation | null;
    }
  | {
      kind: 'human_handover';
      toolUseId: string;
      processRef: string;
      reason: string;
      promptKind: AgentSessionReadOutput_HumanHandoverPromptKind;
    };
/**
 * Only access-expanding child decisions can require a parent's human confirmation.
 */
export type AgentSessionReadOutput_SessionApprovalAnswer =
  | {
      kind: 'service_approval';
      decision: AgentSessionReadOutput_ApprovalAllow;
    }
  | {
      kind: 'permissions';
      decision: AgentSessionReadOutput_PermissionApproval;
    }
  | {
      kind: 'client_capability';
      decision: AgentSessionReadOutput_ApprovalAllow;
    };
export type AgentSessionReadOutput_ApprovalAllow = 'allow';
export type AgentSessionReadOutput_PermissionApproval = {
  decision: 'allow';
  permissions: AgentSessionReadOutput_Permissions;
  scope: AgentSessionReadOutput_PermissionScope;
};
export type AgentSessionReadOutput_Scope = 'subtree' | 'exact';
/**
 * Equal-path conflict priority is different from authority breadth: deny wins.
 */
export type AgentSessionReadOutput_Access = 'read' | 'write' | 'deny';
export type AgentSessionReadOutput_Network =
  | ('denied' | 'allowed')
  | {
      restricted: {
        destinations: AgentSessionReadOutput_Destination[];
      };
    };
/**
 * The Host supplies the real operation description; it is display information,
 * not authority inferred from a command string or a plugin-supplied Session ID.
 */
export type AgentSessionReadOutput_PermissionScope = 'once' | 'run' | 'session';
export type AgentSessionReadOutput_AuthorizationObligation =
  | {
      kind: 'call';
      operation_id: string;
    }
  | {
      kind: 'external';
      task: AgentSessionReadOutput_ExternalTaskId;
      operation: string;
    }
  | {
      kind: 'tool';
      tool: AgentSessionReadOutput_ToolKey;
    }
  | {
      kind: 'cell';
      cell: AgentSessionReadOutput_CellId;
      operation: string;
    };
export type AgentSessionReadOutput_ExternalTaskId = string;
export type AgentSessionReadOutput_ModelAttemptId = string;
export type AgentSessionReadOutput_CellId = string;
/**
 * The tool family whose authority raised a permission request.
 */
export type AgentSessionReadOutput_PermissionSource = 'processes' | 'web' | 'files';
export type AgentSessionReadOutput_FormField = {
  name: string;
  label: string;
  required: boolean;
  description?: string | null;
  [k: string]: unknown | undefined;
} & AgentSessionReadOutput_FormField1;
export type AgentSessionReadOutput_FormField1 =
  | {
      kind: 'string';
      default?: string | null;
      minLength?: number | null;
      maxLength?: number | null;
      format?: AgentSessionReadOutput_FormFormat | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'number';
      default?: number | null;
      minimum?: number | null;
      maximum?: number | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'integer';
      default?: number | null;
      minimum?: number | null;
      maximum?: number | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'boolean';
      default?: boolean | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'single_select';
      options: AgentSessionReadOutput_FormOption[];
      default?: string | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'multi_select';
      options: AgentSessionReadOutput_FormOption[];
      default?: string[] | null;
      minItems?: number | null;
      maxItems?: number | null;
      [k: string]: unknown | undefined;
    };
export type AgentSessionReadOutput_FormFormat = 'email' | 'uri' | 'date' | 'date-time';
export type AgentSessionReadOutput_GrantCapability =
  | ('browser' | 'computer_audio' | 'desktop_mcp' | 'mcp')
  | 'browser_download'
  | 'browser_history'
  | 'browser_upload';
export type AgentSessionReadOutput_GrantScope =
  | {
      kind: 'browser_origin';
      origin: string;
    }
  | {
      kind: 'browser_profile';
      browserId: string;
      generation: string;
    }
  | {
      kind: 'capability';
    }
  | {
      kind: 'mcp_tool';
      serverId: string;
      toolName: string;
    };
/**
 * A macOS privacy grant (TCC) that the Host process itself needs before native
 * Computer Use can run. This is operating-system state the user changes in
 * System Settings, not a Maka grant; the Host observes it and commits the outcome.
 */
export type AgentSessionReadOutput_SystemPermissionGrant = 'accessibility' | 'screen_recording';
export type AgentSessionReadOutput_HumanHandoverPromptKind =
  | 'secret_prompt'
  | 'suspected_prompt'
  | 'explicit_handover';
export type AgentSessionReadOutput_InteractionOutcome =
  | {
      kind: 'session_approval_decision';
      decision: AgentSessionReadOutput_Decision;
      committedAt: number;
    }
  | {
      kind: 'service_approval_decision';
      decision: AgentSessionReadOutput_Decision;
      committedAt: number;
    }
  | {
      kind: 'permissions_decision';
      decision: AgentSessionReadOutput_PermissionDecision;
      committedAt: number;
    }
  | {
      kind: 'question_answer';
      answers: (string | null)[];
      committedAt: number;
    }
  | ((
      | {
          action: 'accept';
          values: {
            [k: string]: AgentSessionReadOutput_FormValue | undefined;
          };
          [k: string]: unknown | undefined;
        }
      | {
          action: 'decline';
          [k: string]: unknown | undefined;
        }
      | {
          action: 'cancel';
          [k: string]: unknown | undefined;
        }
    ) & {
      kind: 'form_answer';
      committedAt: number;
      [k: string]: unknown | undefined;
    })
  | {
      kind: 'client_capability_decision';
      decision: AgentSessionReadOutput_Decision;
      committedAt: number;
    }
  | {
      kind: 'historical_decision';
      decision: string;
      committedAt: number;
    }
  | {
      kind: 'system_permission_granted';
      committedAt: number;
    }
  | {
      kind: 'human_handover_completed';
      committedAt: number;
    }
  | {
      kind: 'closure';
      reason: AgentSessionReadOutput_ClosureReason;
      committedAt: number;
    };
export type AgentSessionReadOutput_Decision = 'allow' | 'deny';
export type AgentSessionReadOutput_PermissionDecision =
  | {
      decision: 'deny';
    }
  | {
      decision: 'allow';
      permissions: AgentSessionReadOutput_Permissions;
      scope: AgentSessionReadOutput_PermissionScope;
    };
export type AgentSessionReadOutput_FormValue = string | number | boolean | string[];
export type AgentSessionReadOutput_ClosureReason =
  | 'steered'
  | 'run_stopped'
  | 'run_terminal'
  | 'producer_cancelled'
  | 'timed_out'
  | 'host_restarted'
  | 'provider_disconnected';
export type AgentSessionReadOutput_AgentRoomParticipantActivity = 'idle' | 'working' | 'waiting';
export type AgentSessionReadOutput_AgentSessionTranscript =
  | {
      kind: 'agent';
      items: AgentSessionReadOutput_AgentTranscriptEntry[];
      beforeCursor?: string | null;
      afterCursor?: string | null;
    }
  | {
      kind: 'room';
      items: AgentSessionReadOutput_AgentRoomPostEntry[];
      beforeCursor?: string | null;
      afterCursor?: string | null;
    };
export type AgentSessionReadOutput_AgentRoomAuthor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      execution: AgentSessionReadOutput_ExecutionIdentity;
    }
  | {
      kind: 'remote';
      rootId: string;
      sessionId: string;
    }
  | {
      kind: 'remote_human';
      rootId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
      displayName: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
      displayName: string;
      ownerName?: string | null;
    }
  | {
      kind: 'scheduled';
    };
export type AgentSessionReadOutput_RoomDelivery =
  | {
      kind: 'accepted';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    }
  | {
      kind: 'remote_pending';
      rootId: string;
      sessionId: string;
      opId: string;
    };
/**
 * Derived execution outcome for a Room mention delivery.
 */
export type AgentSessionReadOutput_AgentRoomDeliveryState =
  | {
      kind: 'queued';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
    }
  | {
      kind: 'working';
      sessionId: string;
      messageId: string;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'waiting';
      sessionId: string;
      messageId: string;
      pendingCount: number;
      stoppable?: boolean;
      stopping?: boolean;
    }
  | {
      kind: 'replied';
      sessionId: string;
      messageId: string;
      replyMessageId: string;
    }
  | {
      kind: 'reacted';
      sessionId: string;
      messageId: string;
      emoji: string;
    }
  | {
      kind: 'silent';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'failed';
      sessionId: string;
      messageId: string;
      reason?: string | null;
    }
  | {
      kind: 'stopped';
      sessionId: string;
      messageId: string;
    }
  | {
      kind: 'rejected';
      sessionId: string;
      reason: string;
    };
export type AgentSessionReadOutput_AgentRoomActor =
  | {
      kind: 'human';
    }
  | {
      kind: 'session';
      sessionId: string;
    }
  | {
      kind: 'guest_human';
      membershipId: string;
    }
  | {
      kind: 'guest_agent';
      membershipId: string;
    };
export type AgentSessionReadOutput_AgentSessionSourceRole = 'user' | 'assistant';
export type AgentSessionReadOutput_AgentSessionSourceNext = {
  view: 'source';
  cursor: string;
};
export type AgentSessionSendInput_AgentSendDelivery = 'steer' | 'queue';
export type AgentSessionSendInput_AgentSessionNotifyMode =
  | 'notify_caller'
  | 'deliver_to_user'
  | 'none';
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentSessionSendInput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentSessionSendInput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentSessionSendInput_AgentExecutorSelection;
    };
export type AgentSessionSendInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentSessionSendInput_ExecutorEffort = string;
export type AgentSessionSendInput_RunId = string;
export type AgentSetProjectMcpDecisionInput_AgentProjectMcpDecisionInput = 'trusted' | 'declined';
export type AgentSystemPermissionStatusOutput_AgentSystemPermissionOutcome =
  | {
      kind: 'system_permission_granted';
      committedAt: number;
    }
  | {
      kind: 'closure';
      reason: AgentSystemPermissionStatusOutput_ClosureReason;
      committedAt: number;
    };
export type AgentSystemPermissionStatusOutput_ClosureReason =
  | 'steered'
  | 'run_stopped'
  | 'run_terminal'
  | 'producer_cancelled'
  | 'timed_out'
  | 'host_restarted'
  | 'provider_disconnected';
/**
 * A macOS privacy grant (TCC) that the Host process itself needs before native
 * Computer Use can run. This is operating-system state the user changes in
 * System Settings, not a Maka grant; the Host observes it and commits the outcome.
 */
export type AgentSystemPermissionStatusOutput_SystemPermissionGrant =
  | 'accessibility'
  | 'screen_recording';
export type AgentWatchBakaOutboxOutput_RunId = string;
export type AgentWatchBakaOutboxOutput_CallSpeaker = 'user' | 'baka';
export type AgentWatchBakaOutboxOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentWatchBakaOutboxOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
/**
 * Selection cardinality for an inline Baka decision prompt.
 */
export type AgentWatchBakaOutboxOutput_AgentBakaChoiceMode = 'single' | 'multi';
/**
 * An original row within the actual read capability supplied by the caller.
 * Marker paths are relative to that capability; none of these fields grants access.
 */
export type AgentWatchBakaOutboxOutput_HistoryRowAddress =
  | {
      kind: 'live';
      sequence: number;
      fact: AgentWatchBakaOutboxOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'snapshot';
      path: AgentWatchBakaOutboxOutput_RunId[];
      snapshot: string;
      sequence: number;
      fact: AgentWatchBakaOutboxOutput_FactId;
      itemIndex: number;
    }
  | {
      kind: 'imported';
      path: AgentWatchBakaOutboxOutput_RunId[];
      snapshot: string;
      messageOrdinal: number;
      partOrdinal: number;
    };
export type AgentWatchBakaOutboxOutput_AttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'pdf'
  | 'doc'
  | 'code'
  | 'other';
export type AgentWatchBakaWorkItemsOutput_AgentWorkMode = 'delegated' | 'direct';
export type AgentWatchBakaWorkItemsOutput_AgentWorkBucket = 'needs_you' | 'in_progress' | 'done';
export type AgentWatchBakaWorkItemsOutput_AgentWorkItemOverride = 'proposed' | 'blocked';
/**
 * Selection cardinality for an inline Baka decision prompt.
 */
export type AgentWatchBakaWorkItemsOutput_AgentBakaChoiceMode = 'single' | 'multi';
export type AgentWatchBakaWorkItemsOutput_FactId = string;
/**
 * Who dismissed an open Baka choice card without submitting a choice.
 */
export type AgentWatchBakaWorkItemsOutput_AgentBakaChoiceDismissActor = 'baka' | 'user' | 'system';
export type AgentWatchDesktopOverlayOutput_DesktopMove =
  | {
      position: AgentWatchDesktopOverlayOutput_DesktopPosition;
    }
  | {
      x: number;
      y: number;
    };
export type AgentWatchDesktopOverlayOutput_DesktopPosition =
  | 'cursor'
  | 'auto'
  | 'top_left'
  | 'top_center'
  | 'top_right'
  | 'left'
  | 'center'
  | 'right'
  | 'bottom_left'
  | 'bottom_center'
  | 'bottom_right';
export type AgentWatchDesktopOverlayOutput_DesktopTarget =
  | {
      kind: 'message';
      sessionId: string;
      sequence: number;
    }
  | {
      kind: 'stage';
      sessionId: string;
      sequence: number;
    }
  | {
      kind: 'session';
      sessionId: string;
    };
export type AgentWatchDesktopOverlayOutput_DesktopAttention = 'glance' | 'expand';
export type AgentWatchDesktopOverlayOutput_DesktopPlacement = 'nearby' | 'left' | 'right';
/**
 * Lowercase ASCII role slug matching `<slug>.md` inside an agents directory.
 */
export type AgentWatchRolesOutput_RoleSlug = string;
/**
 * Standard user/project role directories ordered from highest to lowest precedence.
 */
export type AgentWatchRolesOutput_RoleLocation =
  | 'project:maka'
  | 'project:agents'
  | 'user:maka'
  | 'user:agents';
export type AgentWatchRolesOutput_RoleScope = 'project' | 'user';
/**
 * Optional execution target declared in a role file.
 * Supports both native models (portable connection slug or ID) and external executors.
 */
export type AgentWatchRolesOutput_RoleBackend =
  | {
      kind: 'model';
      hostRootId?: string | null;
      /**
       * Connection slug (preferred for local portability) or connection ID.
       */
      connection: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentWatchRolesOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentWatchRolesOutput_AgentExecutorSelection;
    };
export type AgentWatchRolesOutput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
/**
 * Runtime-native effort, not a Host model's closed reasoning enum.
 */
export type AgentWatchRolesOutput_ExecutorEffort = string;
/**
 * The next turn's choice, independent of an already admitted execution.
 * Model revisions are resolved afresh; preferences never grant execution authority.
 */
export type AgentWatchRolesOutput_AgentBackendPreference =
  | {
      kind: 'model';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
      serviceTier?: string | null;
      thinkingLevel?: AgentWatchRolesOutput_ThinkingLevel | null;
    }
  | {
      kind: 'executor';
      selection: AgentWatchRolesOutput_AgentExecutorSelection;
    };
/**
 * Safe declarative workspace access bound for a role.
 * Role files can narrow permissions but can never escalate beyond the caller/Host ceiling.
 */
export type AgentWatchRolesOutput_RolePermissions = 'inherit' | 'read_only' | 'workspace_write';
/**
 * Default workspace isolation strategy when creating a session from this role.
 */
export type AgentWatchRolesOutput_RoleWorkspace = 'same' | 'worktree';
export type AgentWatchRolesOutput_RoleAvailability =
  | {
      kind: 'available';
    }
  | {
      kind: 'disabled';
    }
  | {
      kind: 'backendUnavailable';
    }
  | {
      kind: 'thinkingLevelUnavailable';
    }
  | {
      kind: 'invalidFile';
      message: string;
    };
export type AgentWatchRoomOutput_AgentRoomLinkKind = 'direct' | 'relay';
export type AgentWatchSessionMetadataOutput_AgentSessionKind = 'agent' | 'room';
export type ToolProviderCallToolOutput_ImageDetail = 'auto' | 'low' | 'high' | 'original';
/**
 * Language preference: "auto" or a canonical BCP 47 locale tag.
 */
export type SettingsAssistantPreferencesOutput_LanguagePreference = string;
/**
 * Resolved canonical BCP 47 language tag (for example en, zh-CN, zh-TW, zh-HK, ja, ko, es, fr, de, pt-BR, ru, it).
 */
export type SettingsAssistantPreferencesOutput_Language = string;
export type SettingsAssistantPreferencesOutput_ProfileAvatar = 'blue' | 'green' | 'rose' | 'amber';
export type SettingsAssistantPreferencesOutput_BakaAvatar =
  | {
      kind: 'preset';
      shape: SettingsAssistantPreferencesOutput_BakaAvatarShape;
      color: SettingsAssistantPreferencesOutput_BakaAvatarColor;
    }
  | {
      kind: 'custom';
      defaultAsset: string;
      workingAsset?: string | null;
      waitingAsset?: string | null;
      errorAsset?: string | null;
    };
export type SettingsAssistantPreferencesOutput_BakaAvatarShape =
  | 'classic'
  | 'cloud'
  | 'ghost'
  | 'cat'
  | 'sprout'
  | 'pebble'
  | 'flower'
  | 'robot';
export type SettingsAssistantPreferencesOutput_BakaAvatarColor =
  | 'sky'
  | 'coral'
  | 'mint'
  | 'amber'
  | 'grape'
  | 'teal'
  | 'berry'
  | 'slate';
/**
 * User-facing isolation preset, independent of whether approval may be requested.
 */
export type SettingsAssistantPreferencesOutput_Mode =
  | 'read-only'
  | 'workspace-write'
  | 'danger-full-access';
export type SettingsAssistantPreferencesOutput_ShellPreference = 'auto' | 'git_bash';
export type SettingsAssistantPreferencesOutput_PromptTemplatePinAction = 'send' | 'insert';
export type SettingsAssistantPreferencesOutput_ImageGenerationPolicy =
  | {
      mode: 'auto';
    }
  | {
      mode: 'disabled';
    }
  | {
      mode: 'target';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
    };
export type SettingsAssistantPreferencesOutput_DictationTarget =
  | {
      kind: 'connection';
      connectionId: string;
      protocol: SettingsAssistantPreferencesOutput_DictationProtocol;
      model?: string | null;
    }
  | {
      kind: 'local_native';
      modelId?: string | null;
    };
export type SettingsAssistantPreferencesOutput_DictationProtocol =
  | 'deepseek_tools_asr'
  | 'openai_audio_transcriptions'
  | 'deepgram_listen_v1'
  | 'dashscope_asr'
  | 'volcengine_asr_flash';
export type SettingsAssistantPreferencesOutput_BakaChoiceAutoExpire = 'off' | '24h' | '3d' | '7d';
export type SettingsCatalogModelsInput_CatalogModelReference = Runtime.CatalogModelReference;
export type SettingsChannelPairInput_SettingsChannelPairingDecision =
  | 'pending'
  | 'approved'
  | 'denied';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type SettingsChannelQueryOutput_InstanceId = string[];
export type SettingsChannelQueryOutput_SettingsChannelPairingDecision =
  | 'pending'
  | 'approved'
  | 'denied';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type SettingsChannelSaveInput_InstanceId = string[];
export type SettingsChannelSaveInput_SettingsChannelCredentialAction =
  | 'keep'
  | 'replace'
  | 'delete';
export type SettingsConnectModelShareOutput_ModelShareSourceStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsConnectModelShareOutput_ModelShareConnectionStatus =
  | 'connecting'
  | 'online'
  | 'offline'
  | 'routeExpired'
  | 'revoked'
  | 'expired';
export type SettingsConnectModelShareOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsConnectionUsageLimitsOutput_UsageLimit =
  | {
      kind: 'window';
      label?: string | null;
      period?: SettingsConnectionUsageLimitsOutput_UsagePeriod | null;
      /**
       * Reset time in Unix seconds.
       */
      resetsAt?: number | null;
      usedPercent: number;
      quantity?: SettingsConnectionUsageLimitsOutput_UsageQuantity | null;
      /**
       * Display names of the models sharing this window; empty when it covers every model.
       */
      models?: string[];
    }
  | {
      kind: 'balance';
      label?: string | null;
      amount: number;
      unit?: string | null;
    }
  | {
      kind: 'unlimited';
      label?: string | null;
    }
  | {
      kind: 'disabled';
      label: string;
      period: SettingsConnectionUsageLimitsOutput_UsagePeriod;
    };
export type SettingsConnectionUsageLimitsOutput_UsagePeriod =
  | {
      kind: 'duration';
      seconds: number;
    }
  | {
      kind: 'monthly';
    };
export type SettingsCreateModelShareInviteInput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds?: string[];
      models?: SettingsCreateModelShareInviteInput_ScopedModelRef[];
    };
export type SettingsCreateModelShareInviteInput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes?: string[];
    };
export type SettingsCreateModelShareInviteOutput_ModelShareStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsCreateModelShareInviteOutput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds: string[];
      models: SettingsCreateModelShareInviteOutput_ScopedModelRef[];
    };
export type SettingsCreateModelShareInviteOutput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes: string[];
    };
export type SettingsCreateModelShareInviteOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsDictationStatusOutput_DictationTarget =
  | {
      kind: 'connection';
      connectionId: string;
      protocol: SettingsDictationStatusOutput_DictationProtocol;
      model?: string | null;
    }
  | {
      kind: 'local_native';
      modelId?: string | null;
    };
export type SettingsDictationStatusOutput_DictationProtocol =
  | 'deepseek_tools_asr'
  | 'openai_audio_transcriptions'
  | 'deepgram_listen_v1'
  | 'dashscope_asr'
  | 'volcengine_asr_flash';
export type SettingsDictationStatusOutput_DictationAudioDestination =
  | 'host_loopback'
  | 'remote_endpoint'
  | 'on_device';
export type SettingsListModelSharesOutput_ModelShareStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsListModelSharesOutput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds: string[];
      models: SettingsListModelSharesOutput_ScopedModelRef[];
    };
export type SettingsListModelSharesOutput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes: string[];
    };
export type SettingsListModelSharesOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsListModelSharesOutput_ModelShareSourceStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsListModelSharesOutput_ModelShareConnectionStatus =
  | 'connecting'
  | 'online'
  | 'offline'
  | 'routeExpired'
  | 'revoked'
  | 'expired';
export type SettingsPreviewModelShareOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsReissueModelShareInviteOutput_ModelShareStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsReissueModelShareInviteOutput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds: string[];
      models: SettingsReissueModelShareInviteOutput_ScopedModelRef[];
    };
export type SettingsReissueModelShareInviteOutput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes: string[];
    };
export type SettingsReissueModelShareInviteOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsResolveModelInput_ModelOverride = Runtime.ModelOverride;
export type SettingsStorageCleanupInput_SettingsStorageCleanupAction =
  | {
      kind: 'compact_database';
    }
  | {
      kind: 'reclaim_safe';
      targets: SettingsStorageCleanupInput_SettingsStorageSafeTarget[];
    }
  | {
      kind: 'remove_worktrees';
      ids: string[];
      allowDirtyIds?: string[];
    }
  | {
      kind: 'purge_checkpoints';
      sessionIds: string[];
    }
  | {
      kind: 'remove_orphan_plugin_dir';
      dirName: string;
    }
  | {
      kind: 'apply_storage_lifecycle';
      policy?: SettingsStorageCleanupInput_StorageLifecyclePolicy | null;
      dryRun?: boolean;
      maxSessions?: number | null;
    };
export type SettingsStorageCleanupInput_SettingsStorageSafeTarget =
  | 'database'
  | 'updates_cache'
  | 'host_logs'
  | 'orphan_checkpoints'
  | 'clean_worktrees'
  | 'orphan_plugin_data';
export type SettingsStorageOverviewOutput_SettingsStorageCategoryId =
  | 'conversations'
  | 'worktrees'
  | 'checkpoints'
  | 'search_memory'
  | 'plugins'
  | 'system';
export type SettingsStorageSessionsInput_SettingsStorageSessionFilter =
  | 'all'
  | 'archived'
  | 'media'
  | 'imported';
export type SettingsStorageWorktreesOutput_SettingsStorageWorktreeStatus =
  | 'working'
  | 'idle'
  | 'orphan'
  | 'retired';
export type SettingsStorageWorktreesOutput_SettingsStorageWorktreeGitState =
  | 'clean'
  | 'dirty'
  | 'unknown';
export type SettingsUpdateInput_Nullable_MapOf_ModelOverride = {
  [k: string]: SettingsUpdateInput_ModelOverride | undefined;
} | null;
/**
 * Interpreter used only for model-facing Code Mode cells.
 */
export type SettingsUpdateInput_CodeLanguage = 'javascript' | 'python';
export type SettingsUpdateInput_ThinkingLevel =
  | 'off'
  | 'minimal'
  | 'low'
  | 'medium'
  | 'high'
  | 'xhigh'
  | 'max'
  | 'ultra';
export type SettingsUpdateInput_ApiProtocol =
  | 'openai-chat-completions'
  | 'openai-responses'
  | 'anthropic-messages';
export type SettingsUpdateInput_ModelModality = 'text' | 'image' | 'audio' | 'pdf' | 'video';
export type SettingsUpdateInput_RelayServiceTier = 'fast';
export type SettingsUpdateModelShareInput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds?: string[];
      models?: SettingsUpdateModelShareInput_ScopedModelRef[];
    };
export type SettingsUpdateModelShareInput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes?: string[];
    };
export type SettingsUpdateModelShareOutput_ModelShareStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsUpdateModelShareOutput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds: string[];
      models: SettingsUpdateModelShareOutput_ScopedModelRef[];
    };
export type SettingsUpdateModelShareOutput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes: string[];
    };
export type SettingsUpdateModelShareOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsUsageOutput_UsageActivity =
  | {
      kind: 'model';
      attempt: SettingsUsageOutput_UsageModelAttempt;
    }
  | {
      kind: 'tool';
      attempt: SettingsUsageOutput_ToolUsage;
    };
export type SettingsUsageOutput_UsageOrigin =
  | {
      kind: 'agent';
      execution: SettingsUsageOutput_ExecutionIdentity;
      link: SettingsUsageOutput_AgentStepLink;
      purpose: SettingsUsageOutput_ModelPurpose;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'auxiliary';
      source: SettingsUsageOutput_UsageAuxiliarySource;
      [k: string]: unknown | undefined;
    };
export type SettingsUsageOutput_RunId = string;
export type SettingsUsageOutput_StepId = string;
export type SettingsUsageOutput_ModelAttemptId = string;
export type SettingsUsageOutput_ModelPurpose = 'main' | 'summary';
export type SettingsUsageOutput_UsageAuxiliarySource =
  | {
      kind: 'application_operation';
      source: SettingsUsageOutput_DeploymentRef;
      namespace: SettingsUsageOutput_InstanceId;
      operation: string;
      fingerprint: string;
      /**
       * Absent for the initial attempt, preserving existing source identities.
       */
      attempt?: number | null;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'session_title';
      execution: SettingsUsageOutput_ExecutionIdentity;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'memory_extraction';
      execution: SettingsUsageOutput_ExecutionIdentity;
      operation: string;
      claim_attempt: number;
      attempt: number;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'agent';
      execution: SettingsUsageOutput_ExecutionIdentity;
      operation_id: string;
      [k: string]: unknown | undefined;
    }
  | {
      kind: 'host_effect';
      id: string;
      [k: string]: unknown | undefined;
    };
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type SettingsUsageOutput_InstanceId = string[];
export type SettingsUsageOutput_UsageOutcome = ('success' | 'error' | 'aborted') | 'unknown';
export type SettingsUsageOutput_ToolUsageSource =
  | {
      kind: 'agent';
      execution: SettingsUsageOutput_ExecutionIdentity;
      call: SettingsUsageOutput_ToolCallIdentity;
    }
  | {
      kind: 'cell';
      cell: SettingsUsageOutput_CellId;
      owner: SettingsUsageOutput_CellOwner;
      operation: string;
    }
  | {
      kind: 'external';
      task: SettingsUsageOutput_ExternalTaskId;
      owner: SettingsUsageOutput_RunOwner;
      operation: string;
    };
export type SettingsUsageOutput_ToolOrigin =
  | {
      kind: 'provider';
      link: SettingsUsageOutput_AgentStepLink;
    }
  | {
      kind: 'code_mode';
      cell: SettingsUsageOutput_CellId;
      owner: SettingsUsageOutput_CellOwner;
      parent_operation_id: string;
      parent_tool_call_id: string;
    }
  | {
      kind: 'code_cell';
      cell: SettingsUsageOutput_CellId;
      owner: SettingsUsageOutput_CellOwner;
      parent_operation_id: string;
      parent_tool_call_id: string;
    }
  | {
      kind: 'standalone';
    }
  | {
      kind: 'external';
      task: SettingsUsageOutput_ExternalTaskId;
      operation: string;
      package_id: string;
      entry_id: string;
      activation: string;
    }
  | {
      kind: 'host_sdk';
      package_id: string;
      entry_id: string;
      activation: string;
      parent_operation_id: string | null;
      parent_relationship?: SettingsUsageOutput_HostSdkRelationship | null;
    };
export type SettingsUsageOutput_CellId = string;
export type SettingsUsageOutput_CellOwner =
  | {
      kind: 'agent';
      link: SettingsUsageOutput_AgentStepLink;
      call: string;
    }
  | {
      kind: 'external';
      run: SettingsUsageOutput_RunId;
      key: SettingsUsageOutput_ExternalEffectKey;
    }
  | {
      kind: 'standalone';
      session: string;
    };
export type SettingsUsageOutput_ExternalTaskId = string;
export type SettingsUsageOutput_HostSdkRelationship = {
  kind: 'evaluation_observer';
  epoch: string;
};
export type SettingsUsageOutput_ToolUsageResult =
  | {
      kind: 'rejected';
      reason: SettingsUsageOutput_RejectionKind | null;
    }
  | {
      kind: 'settled';
      startedAt: number;
      outcome: SettingsUsageOutput_UsageToolStatus;
    };
/**
 * Refusal category without input-derived explanation text.
 */
export type SettingsUsageOutput_RejectionKind =
  | 'superseded'
  | 'unavailable'
  | 'invalid_input'
  | 'policy_denied'
  | 'preparation_failed'
  | 'exclusive_conflict'
  | 'cancelled';
export type SettingsUsageOutput_UsageToolStatus = 'success' | 'error' | 'unknown';
export type SettingsUsageOutput_OperationCleanup =
  | {
      kind: 'unconfirmed';
    }
  | {
      kind: 'confirmed';
    }
  | {
      kind: 'failed';
      diagnostic: string;
    };
/**
 * Breakdown selected for a bounded summary page.
 */
export type SettingsUsageSummaryOutput_UsageGroup = 'byProvider' | 'byModel' | 'byTool';
export type SettingsUsageSummaryOutput_UsageToolScope = 'all' | 'provider' | 'cell' | 'external';
export type SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeState =
  | 'missing'
  | 'configured'
  | 'loaded'
  | 'invalid';
export type SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeSourceKind =
  | 'asset'
  | 'env_override'
  | 'missing';
export type SettingsVoiceAssetsStatusOutput_SettingsQwen3Acceleration = 'metal' | 'cpu';
export type SettingsVoiceAssetsStatusOutput_SettingsVoiceAssetInstallState =
  | 'not_installed'
  | 'downloading'
  | 'installed'
  | 'corrupted';
/**
 * Language preference: "auto" or a canonical BCP 47 locale tag.
 */
export type SettingsWatchAssistantPreferencesOutput_LanguagePreference = string;
/**
 * Resolved canonical BCP 47 language tag (for example en, zh-CN, zh-TW, zh-HK, ja, ko, es, fr, de, pt-BR, ru, it).
 */
export type SettingsWatchAssistantPreferencesOutput_Language = string;
export type SettingsWatchAssistantPreferencesOutput_ProfileAvatar =
  | 'blue'
  | 'green'
  | 'rose'
  | 'amber';
export type SettingsWatchAssistantPreferencesOutput_BakaAvatar =
  | {
      kind: 'preset';
      shape: SettingsWatchAssistantPreferencesOutput_BakaAvatarShape;
      color: SettingsWatchAssistantPreferencesOutput_BakaAvatarColor;
    }
  | {
      kind: 'custom';
      defaultAsset: string;
      workingAsset?: string | null;
      waitingAsset?: string | null;
      errorAsset?: string | null;
    };
export type SettingsWatchAssistantPreferencesOutput_BakaAvatarShape =
  | 'classic'
  | 'cloud'
  | 'ghost'
  | 'cat'
  | 'sprout'
  | 'pebble'
  | 'flower'
  | 'robot';
export type SettingsWatchAssistantPreferencesOutput_BakaAvatarColor =
  | 'sky'
  | 'coral'
  | 'mint'
  | 'amber'
  | 'grape'
  | 'teal'
  | 'berry'
  | 'slate';
/**
 * User-facing isolation preset, independent of whether approval may be requested.
 */
export type SettingsWatchAssistantPreferencesOutput_Mode =
  | 'read-only'
  | 'workspace-write'
  | 'danger-full-access';
export type SettingsWatchAssistantPreferencesOutput_ShellPreference = 'auto' | 'git_bash';
export type SettingsWatchAssistantPreferencesOutput_PromptTemplatePinAction = 'send' | 'insert';
export type SettingsWatchAssistantPreferencesOutput_ImageGenerationPolicy =
  | {
      mode: 'auto';
    }
  | {
      mode: 'disabled';
    }
  | {
      mode: 'target';
      hostRootId?: string | null;
      connectionId: string;
      modelId: string;
    };
export type SettingsWatchAssistantPreferencesOutput_DictationTarget =
  | {
      kind: 'connection';
      connectionId: string;
      protocol: SettingsWatchAssistantPreferencesOutput_DictationProtocol;
      model?: string | null;
    }
  | {
      kind: 'local_native';
      modelId?: string | null;
    };
export type SettingsWatchAssistantPreferencesOutput_DictationProtocol =
  | 'deepseek_tools_asr'
  | 'openai_audio_transcriptions'
  | 'deepgram_listen_v1'
  | 'dashscope_asr'
  | 'volcengine_asr_flash';
export type SettingsWatchAssistantPreferencesOutput_BakaChoiceAutoExpire =
  | 'off'
  | '24h'
  | '3d'
  | '7d';
export type SettingsWatchModelSharesOutput_ModelShareStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsWatchModelSharesOutput_ModelShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      connectionIds: string[];
      models: SettingsWatchModelSharesOutput_ScopedModelRef[];
    };
export type SettingsWatchModelSharesOutput_ExternalAgentShareScope =
  | {
      mode: 'none';
    }
  | {
      mode: 'all';
    }
  | {
      mode: 'selected';
      runtimes: string[];
    };
export type SettingsWatchModelSharesOutput_ModelShareScopeMode = 'none' | 'all' | 'selected';
export type SettingsWatchModelSharesOutput_ModelShareSourceStatus =
  | 'pending'
  | 'active'
  | 'revoked'
  | 'expired'
  | 'exhausted';
export type SettingsWatchModelSharesOutput_ModelShareConnectionStatus =
  | 'connecting'
  | 'online'
  | 'offline'
  | 'routeExpired'
  | 'revoked'
  | 'expired';
export type ChannelRuntimeChannelInboundSubmitInput_ChannelAttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'file';
export type ChannelRuntimeChannelInboundSubmitOutput_ChannelFeedbackStage =
  | 'accepted'
  | 'typing'
  | 'completed'
  | 'failed';
export type ChannelRuntimeChannelMediaGetOutput_ChannelAttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'file';
export type ChannelRuntimeChannelMediaPutOutput_ChannelAttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'file';
export type ChannelRuntimeChannelOutboxAckInput_ChannelOutboxAckOutcome =
  | 'delivered'
  | 'retryable_failure'
  | 'terminal_failure';
export type ChannelRuntimeChannelOutboxPullOutput_ChannelAttachmentKind =
  | 'image'
  | 'audio'
  | 'video'
  | 'file';
export type ChannelRuntimeChannelOutboxPullOutput_ChannelFeedbackStage =
  | 'accepted'
  | 'typing'
  | 'completed'
  | 'failed';
/**
 * Hierarchical, stable source keys. Display aliases never become data identities.
 */
export type ChannelRuntimeChannelWorkerAccountsOutput_InstanceId = string[];
export type SettingsAuthenticationProviderOutput_UsageAuthentication =
  | 'provider'
  | 'access_key'
  | 'team_access_key';
/**
 * UI runtime hosting a Room Space's client surface.
 */
export type DeploymentManagerRoomSpacesOutput_RoomSpaceUiRuntime = 'nsh' | 'webview';
export type DeploymentManagerRoomSpacesOutput_RoomSpaceCapability =
  | 'reliable'
  | 'datagram'
  | 'bulk'
  | 'media';
/**
 * A finite transfer of one captured durable display. End installs it; these
 * parts never claim an original-output cursor or a parser continuation point.
 */
export type TerminalReadDisplayOutput_TerminalDisplayPart =
  | {
      kind: 'begin';
      revision: number;
      metadata: TerminalReadDisplayOutput_Metadata;
      scrollbackRows: number;
      lastAlternateSize?: TerminalReadDisplayOutput_TerminalSize | null;
    }
  | {
      kind: 'rows';
      parts: TerminalReadDisplayOutput_RowPart[];
    }
  | {
      kind: 'end';
    };
export type TerminalReadDisplayOutput_CursorShape =
  | 'block'
  | 'underline'
  | 'beam'
  | 'hollow_block'
  | 'hidden';
export type TerminalReadDisplayOutput_MouseTracking = 'none' | 'x10' | 'vt200' | 'drag' | 'any';
export type TerminalReadDisplayOutput_MouseEncoding = 'default' | 'sgr' | 'sgr_pixels';
export type TerminalReadDisplayOutput_Buffer = 'scrollback' | 'screen' | 'last_alternate';
/**
 * Named colors retain their ANSI role (including default foreground/background),
 * while indexed colors retain their exact palette entry even under bold/dim.
 */
export type TerminalReadDisplayOutput_Color =
  | {
      named: number;
    }
  | {
      indexed: number;
    }
  | {
      /**
       * @minItems 3
       * @maxItems 3
       */
      rgb: [number, number, number];
    };
export type NotesApplyPatchOutput_NotesApplyPatchChange =
  | {
      kind: 'added';
      note: NotesApplyPatchOutput_NoteDocument;
    }
  | {
      kind: 'updated';
      note: NotesApplyPatchOutput_NoteDocument;
    }
  | {
      kind: 'deleted';
      id: string;
    }
  | {
      kind: 'moved';
      fromId: string;
      note: NotesApplyPatchOutput_NoteDocument;
    };
export type NotesBacklinksOutput_NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';
export type NotesBacklinksOutput_NoteLinkMatchKind = 'exact_id' | 'title' | 'unique_leaf_id';
export type NotesListOutput_NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';
export type NotesReadInput_NotesReadMode = 'full' | 'outline';
export type NotesResolveLinkInput_NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';
export type NotesResolveLinkOutput_NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';
export type NotesResolveLinkOutput_NoteLinkMatchKind = 'exact_id' | 'title' | 'unique_leaf_id';
export type NotesSearchOutput_NoteLinkSyntax = 'auto' | 'note_uri' | 'wikilink';
export type NotesWriteInput_NotesWriteAction = 'write' | 'patch' | 'move';

export interface ServiceMethods {
  agent: {
    activateCheckpoint: {
      mode: 'mutation';
      input: {
        sessionId: string;
        preparation: Runtime.RecoveryRef;
        title: string;
        permissions: Runtime.AgentWorkspacePermissions;
        backend: Runtime.AgentBackendPreference;
        /**
         * Explicit target capabilities; source tool bindings and credentials are never adopted.
         */
        tools: string[];
        appliedRole?: Runtime.AppliedRole | null;
        acceptExternalWritersRisk: boolean;
      };
      output: {
        session: Runtime.AgentSession;
        logicalSessionId: string;
        activation: string;
      };
    };
    agentRole: {
      mode: 'mutation';
      /**
       * Lean agent-facing tool input for reading or managing file-driven Agent Roles.
       */
      input: {
        hostCapabilityCeiling?: AgentAgentRoleInput_HostCapabilities | null;
        action: AgentAgentRoleInput_AgentRoleToolAction;
        slug?: AgentAgentRoleInput_RoleSlug | null;
        location?: AgentAgentRoleInput_RoleLocation | null;
        expectedDigest?: string | null;
        renameFrom?: AgentAgentRoleInput_RoleSlug | null;
        name?: string | null;
        description?: string;
        instruction?: string;
        backend?: AgentAgentRoleInput_RoleBackend | null;
        permissions?: AgentAgentRoleInput_RolePermissions;
        workspaceMode?: AgentAgentRoleInput_RoleWorkspace;
        skills?: string[];
        enabled?: boolean;
      };
      output:
        | {
            kind: 'listed';
            roles: AgentAgentRoleOutput_RoleSummary[];
            writableLocations: AgentAgentRoleOutput_RoleLocation[];
          }
        | {
            kind: 'read';
            role?: AgentAgentRoleOutput_RoleDetail | null;
          }
        | {
            kind: 'result';
            result: AgentAgentRoleOutput_RoleResult;
          };
    };
    attachmentDescriptor: {
      mode: 'query';
      input: Runtime.AgentAttachmentIsImageRead;
      output: AgentAttachmentDescriptorOutput_AgentAttachmentDescriptor | null;
    };
    attachmentImage: {
      mode: 'query';
      input: Runtime.AgentAttachmentImageRead;
      output: Runtime.AgentAttachmentImagePage;
    };
    attachmentIsImage: {
      mode: 'query';
      input: Runtime.AgentAttachmentIsImageRead;
      output: boolean;
    };
    bakaOutbox: {
      mode: 'query';
      input: {
        callId?: Runtime.RunId | null;
        /**
         * Return messages with a sequence greater than this cursor, oldest first.
         */
        after?: number;
        /**
         * Return the newest messages strictly before this sequence, ordered oldest first.
         */
        before?: number | null;
        /**
         * Return the newest messages at the tail of the outbox, ordered oldest first.
         */
        tail?: boolean;
        /**
         * Most messages to return, at most 100. Zero reads only the head
         * (`sessionId` and `through`).
         */
        limit?: number;
        /**
         * Read this Session's records instead of the current Baka's, so a Baka that was
         * replaced can still be read. Reading grants nothing: only the current Baka
         * speaks.
         */
        sessionId?: string | null;
      };
      output: {
        calls?: AgentBakaOutboxOutput_CallSummary[];
        callRevision?: number;
        utterances?: AgentBakaOutboxOutput_CallUtterance[];
        enabled: boolean;
        /**
         * The registered Baka Session, including while archived or awaiting replacement.
         */
        sessionId?: string | null;
        /**
         * On the unscoped outbox, the Session that openBaka would reuse.
         */
        activeSessionId?: string | null;
        /**
         * Whether the Session that was read is, or once was, a Baka Session.
         */
        isBaka: boolean;
        /**
         * Highest sequence recorded so far; 0 when empty.
         */
        through: number;
        /**
         * Updates existing messages without advancing the unread cursor.
         */
        discoveryLink?: AgentBakaOutboxOutput_AgentBakaDiscoveryLink | null;
        /**
         * Updates an existing message's inline choice resolution without advancing the unread cursor.
         */
        choiceResolution?: AgentBakaOutboxOutput_AgentBakaChoiceResolutionUpdate | null;
        /**
         * Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
         * resolutions (including dismissals) so watch coalescing applies multiple cards losslessly.
         */
        choiceResolutions?: AgentBakaOutboxOutput_AgentBakaChoiceResolutionUpdate[];
        /**
         * Currently open choice cards (unresolved), ordered by sequence.
         */
        openChoices?: AgentBakaOutboxOutput_AgentBakaOpenChoice[];
        /**
         * @maxItems 100
         */
        messages: AgentBakaOutboxOutput_AgentBakaMessage[];
        /**
         * Durable, monotonic acknowledgement of messages actually shown to the user.
         */
        readThrough: number;
        /**
         * Earliest unread direct answer across all pages, including outside this window.
         */
        firstUnreadWorkerSequence?: number | null;
        /**
         * Latest `SendUser` text, bounded for list previews. Never internal model output.
         */
        preview: string;
        /**
         * Pass as `after` to read the next page; absent when caught up.
         */
        nextAfter?: number | null;
        /**
         * Pass as `before` to read an older page; absent once the start of the outbox is reached.
         */
        nextBefore?: number | null;
      };
    };
    bakaWorkItems: {
      mode: 'query';
      input: {};
      output: {
        sessionId?: string | null;
        items: AgentBakaWorkItemsOutput_AgentWorkItem[];
      };
    };
    catalog: {
      mode: 'subscription';
      input: Runtime.AgentList;
      output: Runtime.AgentSessionPage;
    };
    changeBakaWorkItem: {
      mode: 'mutation';
      input:
        | {
            kind: 'adopt';
            rootId?: string | null;
            sessionId: string;
            mode?: AgentChangeBakaWorkItemInput_AgentWorkMode;
          }
        | {
            kind: 'detach';
            rootId?: string | null;
            sessionId: string;
          }
        | {
            kind: 'detach_item';
            id: string;
          }
        | {
            kind: 'set_mode';
            id: string;
            mode: Runtime.AgentWorkMode;
          }
        | {
            kind: 'mute_needs_you';
            id: string;
            muted: boolean;
          };
      output: {
        id: string;
      };
    };
    changeGoal: {
      mode: 'mutation';
      input: Runtime.AgentGoalChange;
      output: Runtime.AgentGoalResult;
    };
    changeMemory: {
      mode: 'mutation';
      input:
        | {
            kind: 'create';
            content: string;
            pinned?: boolean;
            expiresAt?: number | null;
          }
        | {
            kind: 'update';
            id: string;
            content?: string | null;
            pinned?: boolean | null;
            expiresAt?: number | null;
            clearExpiresAt?: boolean;
          }
        | {
            kind: 'delete';
            id: string;
          };
      output:
        | {
            kind: 'saved';
            memory: AgentChangeMemoryOutput_MemoryRecord;
          }
        | {
            kind: 'deleted';
            id: string;
          }
        | {
            kind: 'not_found';
            id: string;
          };
    };
    changeSession: {
      mode: 'mutation';
      input: Runtime.AgentChangeSession;
      output: Runtime.AgentSessionChanged;
    };
    changeSessionGroup: {
      mode: 'mutation';
      input:
        | {
            kind: 'create';
            name: string;
          }
        | {
            kind: 'rename';
            groupId: string;
            name: string;
          }
        | {
            kind: 'delete';
            groupId: string;
          }
        | {
            kind: 'assign_session';
            sessionId: string;
            groupId: string | null;
          };
      output:
        | {
            kind: 'group';
            group: AgentChangeSessionGroupOutput_AgentSessionGroup;
          }
        | {
            kind: 'deleted';
            groupId: string;
          }
        | {
            kind: 'session_updated';
            sessionId: string;
            groupId: string | null;
          }
        | {
            kind: 'not_found';
          }
        | {
            kind: 'invalid';
          };
    };
    changeSessionWorkspace: {
      mode: 'mutation';
      input: {
        sessionId: string;
        expectedRevision: number;
        path: string;
      };
      output:
        | {
            kind: 'changed';
          }
        | {
            kind: 'revision_conflict';
            expected: number;
            actual: number;
          }
        | {
            kind: 'rejected';
            reason: Runtime.AgentRejection;
          };
    };
    checklist: {
      mode: 'query';
      input: Runtime.AgentChecklistRead;
      output: Runtime.AgentChecklist;
    };
    checkpointReceipt: {
      mode: 'query';
      input: {
        reference: AgentCheckpointReceiptInput_RecoveryRef;
        /**
         * The exact original input. Changed input cannot select another publication.
         */
        input: AgentCheckpointReceiptInput_AgentCheckpointPublish;
      };
      output: {
        /**
         * Original Host observation. Domain success never fabricates Host cleanup confirmation.
         */
        operation?: AgentCheckpointReceiptOutput_OperationObservation | null;
        /**
         * Authoritative domain result even when the Host response was lost.
         * Absence is not permission to recapture under a replacement operation.
         */
        publication?: AgentCheckpointReceiptOutput_AgentCheckpointPublication | null;
      };
    };
    codeDefinition: {
      mode: 'query';
      input: {
        sessionId: string;
        path: AgentCodeDefinitionInput_WorkspacePath;
        position: AgentCodeDefinitionInput_AgentCodePosition;
        symbol?: string | null;
        hoverOnly?: boolean;
      };
      output: {
        backend: AgentCodeDefinitionOutput_AgentCodeBackend;
        symbol: string;
        originRange: AgentCodeDefinitionOutput_AgentCodeRange | null;
        locations: AgentCodeDefinitionOutput_AgentCodeLocation[];
      };
    };
    codeHover: {
      mode: 'query';
      input: {
        sessionId: string;
        path: AgentCodeHoverInput_WorkspacePath;
        position: AgentCodeHoverInput_AgentCodePosition;
      };
      output: AgentCodeHoverOutput_AgentCodeHoverResult | null;
    };
    codeReferences: {
      mode: 'query';
      input: {
        sessionId: string;
        path: AgentCodeReferencesInput_WorkspacePath;
        position: AgentCodeReferencesInput_AgentCodePosition;
        symbol?: string | null;
        includeDeclaration?: boolean;
      };
      output: {
        backend: AgentCodeReferencesOutput_AgentCodeBackend;
        symbol: string;
        locations: AgentCodeReferencesOutput_AgentCodeLocation[];
        truncated: boolean;
      };
    };
    compact: {
      mode: 'mutation';
      input: {
        sessionId: string;
        model: Runtime.ModelSelection;
        thinkingLevel?: Runtime.ThinkingLevel | null;
        /**
         * One invocation only; omission uses the Session's effective preference.
         */
        prompt?: string | null;
      };
      output:
        | {
            kind: 'started';
            execution: AgentCompactOutput_AgentExecution;
          }
        | {
            kind: 'rejected';
            reason: AgentCompactOutput_AgentCompactRejection;
          };
    };
    compactionPrompt: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: {
        revision: number;
        prompt: string | null;
        compactionPrompt: string;
        defaultCompactionPrompt: string;
      };
    };
    context: {
      mode: 'query';
      input: Runtime.AgentContextRead;
      output: Runtime.AgentContextReport;
    };
    continuationAvailability: {
      mode: 'query';
      input: Runtime.AgentExecutionRead;
      output:
        | {
            kind: 'ready';
            source: Runtime.AgentExecution;
          }
        | {
            kind: 'rejected';
            reason: Runtime.AgentContinuationRejection;
          };
    };
    continueRun: {
      mode: 'mutation';
      input: Runtime.AgentContinueRun;
      output: Runtime.AgentContinuationResult;
    };
    create: {
      mode: 'mutation';
      input: {
        homeRoom?: AgentCreateInput_AgentHomeRoomRef | null;
        guestAgent?: boolean;
        hostCapabilities?: AgentCreateInput_HostCapabilities;
        /**
         * Immutable memory privacy boundary; descendants inherit it.
         */
        incognito?: boolean;
        kind?: AgentCreateInput_AgentSessionKind;
        bakaWorkMode?: AgentCreateInput_AgentWorkMode | null;
        layout?: AgentCreateInput_RoomLayout | null;
        /**
         * Apply a file-driven Agent Role by slug at creation.
         */
        role?: AgentCreateInput_RoleSlug | null;
        /**
         * Optional explicit location disambiguating project vs user role with the same slug.
         */
        roleLocation?: AgentCreateInput_RoleLocation | null;
        /**
         * Initial next-turn preference; admission resolves it again.
         */
        backend?: AgentCreateInput_AgentBackendPreference | null;
        /**
         * Treat title as a placeholder for one title derived from the first user message.
         */
        automaticTitle?: boolean;
        /**
         * Immutable narrowing of this Agent's installed tools. None uses the installation;
         * an empty list permits no model tools. External executors cannot enforce this.
         */
        tools?: string[] | null;
        /**
         * Optional conversation-specific instructions appended after workspace and role rules.
         */
        systemPrompt?: string | null;
        /**
         * A concise, specific task name people can recognize in navigation; avoid generic worker numbers.
         */
        title: string;
        labels: string[];
        workspace: AgentCreateInput_AgentWorkspaceSelection;
      };
      output: Runtime.AgentCreated;
    };
    createRoomInvite: {
      mode: 'mutation';
      input: {
        sessionId: string;
        mode: AgentCreateRoomInviteInput_AgentRoomInviteMode;
        maxUses: number;
        expiresAtMs: number;
      };
      output: {
        inviteId: string;
        uri: string;
        directOnly: boolean;
      };
    };
    declineProjectMcp: {
      mode: 'mutation';
      input: {
        sessionId: string;
        revision: string;
      };
      output:
        | {
            kind: 'declined';
          }
        | {
            kind: 'changed';
          };
    };
    deleteGitHubToken: {
      mode: 'mutation';
      input: {
        host: string;
      };
      output:
        | {
            kind: 'updated';
            auth: AgentDeleteGitHubTokenOutput_AgentGitHubAuthStatus;
          }
        | {
            kind: 'invalid_token';
          };
    };
    deleteRole: {
      mode: 'mutation';
      input: {
        slug: Runtime.RoleSlug;
        location: Runtime.RoleLocation;
        sessionId?: string | null;
        workspace?: Runtime.AgentWorkspaceSelection | null;
        expectedDigest?: string | null;
      };
      output:
        | {
            kind: 'saved';
            role: AgentDeleteRoleOutput_RoleDetail;
          }
        | {
            kind: 'deleted';
            slug: AgentDeleteRoleOutput_RoleSlug;
            location: AgentDeleteRoleOutput_RoleLocation;
          }
        | {
            kind: 'notFound';
          }
        | {
            kind: 'conflict';
            actualDigest: string;
          }
        | {
            kind: 'slugConflict';
          }
        | {
            kind: 'invalidInput';
            field: string;
          }
        | {
            kind: 'locationUnavailable';
          }
        | {
            kind: 'permissionDenied';
          }
        | {
            kind: 'backendUnavailable';
          }
        | {
            kind: 'thinkingLevelUnavailable';
          };
    };
    deliverRootOperation: {
      mode: 'mutation';
      input: {
        requestDigest: string;
        operation: AgentDeliverRootOperationInput_Operation;
      };
      output: unknown;
    };
    diagnostics: {
      mode: 'query';
      input: Runtime.AgentDiagnostics;
      output: Runtime.AgentDiagnosticPage;
    };
    directories: {
      mode: 'query';
      input: Runtime.AgentDirectories;
      output: Runtime.AgentDirectoryPage;
    };
    dismissBakaChoice: {
      mode: 'mutation';
      /**
       * Close an open Baka choice card on behalf of the user without waking the Baka.
       */
      input: {
        sessionId: string;
        sequence: number;
        choiceId: string;
        reason?: string | null;
      };
      /**
       * Atomic settlement outcome for `agent.dismissBakaChoice`.
       */
      output:
        | {
            kind: 'dismissed';
            sequence: number;
            choiceId: string;
            resolution: AgentDismissBakaChoiceOutput_AgentBakaChoiceResolution;
            choiceResolutionRevision: number;
          }
        | {
            kind: 'already_resolved';
            sequence: number;
            choiceId: string;
            resolution: AgentDismissBakaChoiceOutput_AgentBakaChoiceResolution;
            choiceResolutionRevision?: number | null;
          };
    };
    editQueue: {
      mode: 'mutation';
      input: Runtime.AgentQueueMutation;
      output: Runtime.AgentQueueMutationResult;
    };
    execution: {
      mode: 'query';
      input: Runtime.AgentExecutionRead;
      output: Runtime.AgentExecutionResult;
    };
    executorSetup: {
      mode: 'mutation';
      input: Runtime.AgentExecutorSetup;
      output: Runtime.ExecutorSetupResult;
    };
    executors: {
      mode: 'query';
      input: Runtime.AgentExecutorsRead;
      output: Runtime.AgentExecutors;
    };
    externalAcpCandidates: {
      mode: 'query';
      input: Runtime.AgentExternalAcpCandidatesRead;
      output: Runtime.AgentExternalAcpCandidates;
    };
    externalAgents: {
      mode: 'query';
      input: Runtime.AgentExternalAgentsRead;
      output: Runtime.AgentExternalAgents;
    };
    externalUsageLimits: {
      mode: 'query';
      input: {
        runtime: string;
        refresh?: boolean;
      };
      output:
        | {
            kind: 'ready';
            limits: AgentExternalUsageLimitsOutput_UsageLimit[];
            refreshing?: boolean;
          }
        | {
            kind: 'unsupported';
          }
        | {
            kind: 'unavailable';
          };
    };
    fileCandidates: {
      mode: 'subscription';
      input: Runtime.AgentFileCandidatesRead;
      output: Runtime.AgentFileCandidates | null;
    };
    fork: {
      mode: 'mutation';
      input: Runtime.AgentFork;
      output: Runtime.AgentForkResult;
    };
    forkReceipt: {
      mode: 'query';
      input: Runtime.AgentForkReceipt;
      output: Runtime.AgentForkReceiptResult;
    };
    gitCompare: {
      mode: 'query';
      input: {
        sessionId: string;
        spec: AgentGitCompareInput_AgentGitCompareSpec;
        includePatch?: boolean;
        worktreePath?: string | null;
      };
      output: AgentGitCompareOutput_AgentGitCompare | null;
    };
    gitCompareDiff: {
      mode: 'query';
      input: {
        sessionId: string;
        spec: AgentGitCompareDiffInput_AgentGitCompareSpec;
        path: AgentGitCompareDiffInput_WorkspacePath;
        worktreePath?: string | null;
      };
      output: Runtime.GitDiff | null;
    };
    gitDiff: {
      mode: 'query';
      input: Runtime.AgentGitDiffRead;
      output: Runtime.GitDiff | null;
    };
    gitRevisions: {
      mode: 'query';
      input: {
        sessionId: string;
        worktreePath?: string | null;
      };
      output: AgentGitRevisionsOutput_AgentGitRevisions | null;
    };
    gitStatus: {
      mode: 'query';
      input: {
        sessionId: string;
        worktreePath?: string | null;
      };
      output: Runtime.GitStatus | null;
    };
    gitWorkspaceDiff: {
      mode: 'query';
      input: {
        sessionId: string;
        area?: Runtime.GitArea | null;
        worktreePath?: string | null;
      };
      output: AgentGitWorkspaceDiffOutput_GitWorkspaceDiff | null;
    };
    githubCommentPullRequest: {
      mode: 'mutation';
      input: {
        sessionId: string;
        repo?: AgentGithubCommentPullRequestInput_AgentGitHubRepoRef | null;
        number: number;
        body: string;
      };
      output:
        | {
            kind: 'replied';
            comment: AgentGithubCommentPullRequestOutput_AgentGitHubReviewComment;
          }
        | {
            kind: 'unauthorized';
            message: string;
          }
        | {
            kind: 'rejected';
            message: string;
          };
    };
    githubPullRequestDetail: {
      mode: 'query';
      input: {
        sessionId: string;
        repo?: AgentGithubPullRequestDetailInput_AgentGitHubRepoRef | null;
        number: number;
        includePatch?: boolean;
      };
      output:
        | {
            kind: 'ready';
            detail: AgentGithubPullRequestDetailOutput_AgentGitHubPullDetail;
          }
        | {
            kind: 'unauthorized';
            repo: AgentGithubPullRequestDetailOutput_AgentGitHubRepoRef;
            auth: AgentGithubPullRequestDetailOutput_AgentGitHubAuthStatus;
            message: string;
          }
        | {
            kind: 'not_found';
            repo: AgentGithubPullRequestDetailOutput_AgentGitHubRepoRef;
            auth: AgentGithubPullRequestDetailOutput_AgentGitHubAuthStatus;
            number: number;
          }
        | {
            kind: 'error';
            repo: AgentGithubPullRequestDetailOutput_AgentGitHubRepoRef | null;
            auth: AgentGithubPullRequestDetailOutput_AgentGitHubAuthStatus;
            message: string;
          };
    };
    githubPullRequestFileDiff: {
      mode: 'query';
      input: {
        sessionId: string;
        repo?: AgentGithubPullRequestFileDiffInput_AgentGitHubRepoRef | null;
        number: number;
        path: string;
        baseSha?: string | null;
        headSha?: string | null;
      };
      output:
        | {
            kind: 'full';
            patch: string;
            before: string;
            after: string;
            digest: string;
          }
        | {
            kind: 'patch_only';
            patch: string;
            digest: string;
          }
        | {
            kind: 'binary';
          }
        | {
            kind: 'large';
          }
        | {
            kind: 'not_found';
          };
    };
    githubPullRequests: {
      mode: 'query';
      input: {
        sessionId: string;
        repo?: AgentGithubPullRequestsInput_AgentGitHubRepoRef | null;
        state?: AgentGithubPullRequestsInput_AgentGitHubPullStateFilter;
        headBranch?: string | null;
      };
      output:
        | {
            kind: 'ready';
            repo: AgentGithubPullRequestsOutput_AgentGitHubRepoRef;
            remotes: AgentGithubPullRequestsOutput_AgentGitHubRepoRef[];
            auth: AgentGithubPullRequestsOutput_AgentGitHubAuthStatus;
            currentBranchPr: number | null;
            pulls: AgentGithubPullRequestsOutput_AgentGitHubPullSummary[];
          }
        | {
            kind: 'no_remote';
            remotes: AgentGithubPullRequestsOutput_AgentGitHubRepoRef[];
          }
        | {
            kind: 'unauthorized';
            repo: AgentGithubPullRequestsOutput_AgentGitHubRepoRef;
            remotes: AgentGithubPullRequestsOutput_AgentGitHubRepoRef[];
            auth: AgentGithubPullRequestsOutput_AgentGitHubAuthStatus;
            message: string;
          }
        | {
            kind: 'error';
            repo: AgentGithubPullRequestsOutput_AgentGitHubRepoRef | null;
            remotes: AgentGithubPullRequestsOutput_AgentGitHubRepoRef[];
            auth: AgentGithubPullRequestsOutput_AgentGitHubAuthStatus;
            message: string;
          };
    };
    githubReplyComment: {
      mode: 'mutation';
      input: {
        sessionId: string;
        repo?: AgentGithubReplyCommentInput_AgentGitHubRepoRef | null;
        number: number;
        commentId: number;
        body: string;
      };
      output:
        | {
            kind: 'replied';
            comment: AgentGithubReplyCommentOutput_AgentGitHubReviewComment;
          }
        | {
            kind: 'unauthorized';
            message: string;
          }
        | {
            kind: 'rejected';
            message: string;
          };
    };
    githubSubmitReview: {
      mode: 'mutation';
      input: {
        sessionId: string;
        repo?: AgentGithubSubmitReviewInput_AgentGitHubRepoRef | null;
        number: number;
        expectedHeadSha: string;
        event: AgentGithubSubmitReviewInput_AgentGitHubReviewEvent;
        body?: string;
        comments?: AgentGithubSubmitReviewInput_AgentGitHubDraftReviewComment[];
      };
      output:
        | {
            kind: 'submitted';
            reviewId: number;
            state: string;
            htmlUrl: string;
          }
        | {
            kind: 'stale_head';
            actualHeadSha: string;
          }
        | {
            kind: 'unauthorized';
            message: string;
          }
        | {
            kind: 'rejected';
            message: string;
          };
    };
    globalInstructions: {
      mode: 'query';
      input: Runtime.AgentGlobalInstructionsRead;
      output: Runtime.AgentGlobalInstructionsView;
    };
    goal: {
      mode: 'query';
      input: Runtime.AgentGoalRead;
      output: Runtime.AgentGoalView;
    };
    history: {
      mode: 'query';
      input: Runtime.AgentHistoryRead;
      output: Runtime.AgentHistoryPage;
    };
    historyCheckpointHead: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: AgentHistoryCheckpointHeadOutput_AgentHistoryCheckpointHead | null;
    };
    historyCheckpointLoadReceipt: {
      mode: 'query';
      input: {
        reference: AgentHistoryCheckpointLoadReceiptInput_RecoveryRef;
        input: AgentHistoryCheckpointLoadReceiptInput_AgentHistoryCheckpointRead;
      };
      output: {
        operation?: AgentHistoryCheckpointLoadReceiptOutput_OperationObservation | null;
        load?: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointLoad | null;
      };
    };
    historyImages: {
      mode: 'query';
      input: {
        sessionId: string;
        through: number;
        /**
         * Any original row in the Run whose images are listed.
         */
        position: AgentHistoryImagesInput_HistoryRowAddress;
        after?: number | null;
      };
      /**
       * The Run's tool results that produced images, oldest first, each with its call.
       */
      output: {
        tools: Runtime.HistoryTool[];
        next?: number | null;
        [k: string]: unknown | undefined;
      };
    };
    historyLandmarks: {
      mode: 'query';
      input: Runtime.AgentHistoryLandmarksRead;
      output: Runtime.AgentHistoryLandmarks;
    };
    historyPrompt: {
      mode: 'query';
      input: Runtime.AgentHistoryPromptRead;
      output: Runtime.AgentHistoryPrompt | null;
    };
    historyRequestContext: {
      mode: 'query';
      input: {
        sessionId: string;
        through: number;
        /**
         * Any original row in the Run being inspected.
         */
        position: AgentHistoryRequestContextInput_HistoryRowAddress;
        attemptId: AgentHistoryRequestContextInput_ModelAttemptId;
        section: AgentHistoryRequestContextInput_AgentHistoryRequestContextSection;
        cursor?: string | null;
      };
      output:
        | {
            section: 'overview';
            fidelity: AgentHistoryRequestContextOutput_AgentHistoryRequestContextFidelity;
            stepId: AgentHistoryRequestContextOutput_StepId;
            attemptId: AgentHistoryRequestContextOutput_ModelAttemptId;
            purpose: AgentHistoryRequestContextOutput_ModelPurpose;
            parameters: AgentHistoryRequestContextOutput_AgentHistoryRequestContextParameters;
            breakdown: AgentHistoryRequestContextOutput_PreparedContextBreakdown;
            estimatedInputTokens: number;
            contextWindow?: number | null;
            inputLimit?: number | null;
            declaredWindow?: number | null;
            messageCount: number;
            toolCount: number;
            systemEstimatedTokens: number;
            systemPrompt?: AgentHistoryRequestContextOutput_AgentHistoryRequestSystemPrompt | null;
            compaction?: AgentHistoryRequestContextOutput_AgentHistoryRequestCompactionInfo | null;
            usage?: AgentHistoryRequestContextOutput_ModelUsage | null;
            outcome?: AgentHistoryRequestContextOutput_UsageOutcome | null;
            [k: string]: unknown | undefined;
          }
        | {
            section: 'messages';
            fidelity: AgentHistoryRequestContextOutput_AgentHistoryRequestContextFidelity;
            totalCount: number;
            messages: AgentHistoryRequestContextOutput_AgentHistoryRequestContextMessage[];
            nextCursor?: string | null;
            [k: string]: unknown | undefined;
          }
        | {
            section: 'tools';
            fidelity: AgentHistoryRequestContextOutput_AgentHistoryRequestContextFidelity;
            totalCount: number;
            toolCatalogDigest: string;
            tools: AgentHistoryRequestContextOutput_AgentHistoryRequestContextTool[];
            nextCursor?: string | null;
            [k: string]: unknown | undefined;
          };
    };
    historyRequests: {
      mode: 'query';
      input: {
        sessionId: string;
        through: number;
        /**
         * Any original row in the Run being inspected.
         */
        position: AgentHistoryRequestsInput_HistoryRowAddress;
        after?: number | null;
      };
      output: {
        requests: AgentHistoryRequestsOutput_AgentHistoryRequest[];
        next?: number | null;
        runTerminated: boolean;
        [k: string]: unknown | undefined;
      };
    };
    historyTranscript: {
      mode: 'query';
      input: {
        sessionId: string;
        through: number;
        position: Runtime.HistoryRowAddress;
        transcriptId: string;
        offset: number;
      };
      output: {
        offset: number;
        totalBytes: number;
        text: string;
      };
    };
    hostPermissions: {
      mode: 'query';
      input: {
        /**
         * Omit for all grants. An empty selection returns only the Host identity.
         */
        grants?: Runtime.SystemPermissionGrant[] | null;
      };
      output: {
        stateDomain: string;
        supported: boolean;
        application: string;
        bundlePath: string | null;
        grants: AgentHostPermissionsOutput_HostGrantState[];
      };
    };
    import: {
      mode: 'mutation';
      input: Runtime.AgentImportChange;
      output: Runtime.AgentImportResult;
    };
    importDirectories: {
      mode: 'query';
      input: Runtime.AgentDirectories;
      output: Runtime.AgentDirectoryPage;
    };
    imports: {
      mode: 'query';
      input: Runtime.AgentImportsRead;
      output: Runtime.AgentImportsPage;
    };
    interaction: {
      mode: 'query';
      input: Runtime.AgentInteractionRead;
      output: Runtime.InteractionRecord;
    };
    joinRoom: {
      mode: 'mutation';
      input: {
        newAgent?: boolean;
        uri: string;
        name: string;
        sessionId?: string | null;
        agentDisplayName?: string | null;
      };
      output: {
        sessionId: string;
        membershipId: string;
      };
    };
    joinedRooms: {
      mode: 'query';
      input: {};
      output: {
        rooms: AgentJoinedRoomsOutput_AgentJoinedRoomSummary[];
      };
    };
    leaveRoom: {
      mode: 'mutation';
      input: {
        sessionId: string;
        archiveAgent?: boolean;
      };
      output: boolean;
    };
    list: {
      mode: 'query';
      input: Runtime.AgentList;
      output: Runtime.AgentSessionPage;
    };
    listDirectory: {
      mode: 'query';
      input: {
        sessionId: string;
        path: AgentListDirectoryInput_FileReadPath | null;
        after: AgentListDirectoryInput_AgentDirectoryListCursor | null;
      };
      output: {
        directoryIdentity: string;
        entries: AgentListDirectoryOutput_AgentDirectoryListEntry[];
        next: AgentListDirectoryOutput_AgentDirectoryListCursor | null;
        hasOmittedEntries?: boolean;
        workspaceRoot?: boolean;
      };
    };
    listFiles: {
      mode: 'query';
      input: Runtime.AgentFileListRead;
      output: Runtime.AgentFilePage;
    };
    listRootSessions: {
      mode: 'query';
      input: {
        /**
         * Optional peer Root ID (64-char hex) to list non-private Sessions on another computer.
         */
        rootId?: string | null;
        kind?: AgentListRootSessionsInput_AgentSessionKind | null;
        scope?: AgentListRootSessionsInput_AgentSessionToolScope;
        /**
         * Optional parent Session ID when scope is "children"; defaults to your own Session.
         */
        parentSessionId?: string | null;
        /**
         * Case-insensitive substring matched against title or workspace path.
         */
        query?: string | null;
        workspacePath?: string | null;
        activity?: AgentListRootSessionsInput_AgentSessionActivity | null;
        limit?: number | null;
        cursor?: string | null;
      };
      output: {
        sessions: AgentListRootSessionsOutput_AgentSessionSummary[];
        nextCursor?: string | null;
        /**
         * Other computers enrolled on the same Maka Server (returned on local listings).
         */
        peers?: AgentListRootSessionsOutput_AgentRemotePeerSummary[];
      };
    };
    loadHistoryCheckpoint: {
      mode: 'mutation';
      input: {
        sessionId: string;
        /**
         * Only the exact currently retained revision is readable; no latest fallback.
         */
        revision: string;
      };
      output: {
        head: AgentLoadHistoryCheckpointOutput_AgentHistoryCheckpointHead;
        inspection: AgentLoadHistoryCheckpointOutput_AgentCheckpointInspection;
        state: AgentLoadHistoryCheckpointOutput_AgentCheckpointLoadState;
      };
    };
    loadedHistoryCheckpointArtifact: {
      mode: 'subscription';
      input: {
        inspection: AgentLoadedHistoryCheckpointArtifactInput_AgentCheckpointInspection;
        path?: AgentLoadedHistoryCheckpointArtifactInput_RunId[];
        sessionId: string;
        artifactId: string;
        offset: number;
      };
      output: AgentLoadedHistoryCheckpointArtifactOutput_AgentCheckpointArtifactChunk | null;
    };
    loadedHistoryCheckpointArtifacts: {
      mode: 'query';
      input: {
        inspection: AgentLoadedHistoryCheckpointArtifactsInput_AgentCheckpointInspection;
        /**
         * Original historical marker path, validated from the inspection root.
         */
        path?: AgentLoadedHistoryCheckpointArtifactsInput_RunId[];
        sessionId: string;
        offset: number;
      };
      output: {
        artifacts: AgentLoadedHistoryCheckpointArtifactsOutput_AgentCheckpointArtifact[];
        nextOffset: number | null;
      };
    };
    loadedHistoryCheckpointAttachmentImage: {
      mode: 'query';
      input: {
        inspection: AgentLoadedHistoryCheckpointAttachmentImageInput_AgentCheckpointInspection;
        position: AgentLoadedHistoryCheckpointAttachmentImageInput_HistoryRowAddress;
        attachmentIndex: number;
        offset?: number;
      };
      /**
       * A bounded image read through an actual history source capability, without a live Root fence.
       */
      output: {
        kind: 'ready';
        position: Runtime.HistoryRowAddress;
        offset: number;
        totalBytes: number;
        mimeType: string;
        digest: string;
        data: string;
      };
    };
    loadedHistoryCheckpointHistory: {
      mode: 'query';
      input: {
        inspection: AgentLoadedHistoryCheckpointHistoryInput_AgentCheckpointInspection;
        sessionId: string;
        position: AgentLoadedHistoryCheckpointHistoryInput_HistoryPosition;
        includeThinking?: boolean;
        view?: AgentLoadedHistoryCheckpointHistoryInput_HistoryView;
      };
      output: Runtime.AgentHistoryPage;
    };
    loadedHistoryCheckpointSource: {
      mode: 'query';
      input: {
        inspection: AgentLoadedHistoryCheckpointSourceInput_AgentCheckpointInspection;
        address: AgentLoadedHistoryCheckpointSourceInput_HistoryRowAddress;
        field: AgentLoadedHistoryCheckpointSourceInput_SourceField;
        path?: AgentLoadedHistoryCheckpointSourceInput_HistorySourceSegment[] | null;
        position: AgentLoadedHistoryCheckpointSourceInput_SourcePosition;
      };
      output: Runtime.HistorySource;
    };
    loadedHistoryCheckpointToolImage: {
      mode: 'query';
      input: {
        inspection: AgentLoadedHistoryCheckpointToolImageInput_AgentCheckpointInspection;
        position: AgentLoadedHistoryCheckpointToolImageInput_HistoryRowAddress;
        image?: number | null;
        offset?: number;
      };
      /**
       * A bounded image read through an actual history source capability, without a live Root fence.
       */
      output: {
        kind: 'ready';
        position: Runtime.HistoryRowAddress;
        offset: number;
        totalBytes: number;
        mimeType: string;
        digest: string;
        data: string;
      };
    };
    loadedMemories: {
      mode: 'query';
      input: {
        sessionId: string;
        runId: Runtime.RunId;
      };
      output: AgentLoadedMemoriesOutput_LoadedMemory[];
    };
    lookupSubmission: {
      mode: 'query';
      input: {
        sessionId: string;
        idempotencyKey: string;
      };
      output: string | null;
    };
    manageMcpServer: {
      mode: 'mutation';
      input: Runtime.AgentMcpConfigurationChange;
      output: Runtime.AgentMcpConfigurationResult;
    };
    manageMemory: {
      mode: 'mutation';
      input: {
        action: AgentManageMemoryInput_ManageMemoryAction;
        id?: string | null;
        content?: string | null;
        pinned?: boolean | null;
        expiresInDays?: number | null;
        expiresDate?: string | null;
        clearExpiry?: boolean;
        pinnedOnly?: boolean;
        query?: string | null;
        limit?: number | null;
      };
      output: {
        ok: boolean;
        id?: string | null;
        pinned?: boolean | null;
        expiresAt?: number | null;
        counts: AgentManageMemoryOutput_MemoryCounts;
        entries?: AgentManageMemoryOutput_ManageMemoryListItem[] | null;
      };
    };
    manageMemoryList: {
      mode: 'query';
      input: {
        pinnedOnly?: boolean;
        query?: string | null;
        limit?: number | null;
      };
      output: {
        ok: boolean;
        id?: string | null;
        pinned?: boolean | null;
        expiresAt?: number | null;
        counts: AgentManageMemoryListOutput_MemoryCounts;
        entries?: AgentManageMemoryListOutput_ManageMemoryListItem[] | null;
      };
    };
    markBakaRead: {
      mode: 'mutation';
      /**
       * Acknowledge only the outbox sequence actually exposed in the foreground UI.
       */
      input: {
        sessionId: string;
        through: number;
      };
      output: {
        calls?: AgentMarkBakaReadOutput_CallSummary[];
        callRevision?: number;
        utterances?: AgentMarkBakaReadOutput_CallUtterance[];
        enabled: boolean;
        /**
         * The registered Baka Session, including while archived or awaiting replacement.
         */
        sessionId?: string | null;
        /**
         * On the unscoped outbox, the Session that openBaka would reuse.
         */
        activeSessionId?: string | null;
        /**
         * Whether the Session that was read is, or once was, a Baka Session.
         */
        isBaka: boolean;
        /**
         * Highest sequence recorded so far; 0 when empty.
         */
        through: number;
        /**
         * Updates existing messages without advancing the unread cursor.
         */
        discoveryLink?: AgentMarkBakaReadOutput_AgentBakaDiscoveryLink | null;
        /**
         * Updates an existing message's inline choice resolution without advancing the unread cursor.
         */
        choiceResolution?: AgentMarkBakaReadOutput_AgentBakaChoiceResolutionUpdate | null;
        /**
         * Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
         * resolutions (including dismissals) so watch coalescing applies multiple cards losslessly.
         */
        choiceResolutions?: AgentMarkBakaReadOutput_AgentBakaChoiceResolutionUpdate[];
        /**
         * Currently open choice cards (unresolved), ordered by sequence.
         */
        openChoices?: AgentMarkBakaReadOutput_AgentBakaOpenChoice[];
        /**
         * @maxItems 100
         */
        messages: AgentMarkBakaReadOutput_AgentBakaMessage[];
        /**
         * Durable, monotonic acknowledgement of messages actually shown to the user.
         */
        readThrough: number;
        /**
         * Earliest unread direct answer across all pages, including outside this window.
         */
        firstUnreadWorkerSequence?: number | null;
        /**
         * Latest `SendUser` text, bounded for list previews. Never internal model output.
         */
        preview: string;
        /**
         * Pass as `after` to read the next page; absent when caught up.
         */
        nextAfter?: number | null;
        /**
         * Pass as `before` to read an older page; absent once the start of the outbox is reached.
         */
        nextBefore?: number | null;
      };
    };
    markRead: {
      mode: 'mutation';
      input: Runtime.AgentMarkRead;
      output: Runtime.AgentMarkReadResult;
    };
    mcpConfigurations: {
      mode: 'query';
      input: Runtime.AgentMcpConfigurations;
      output: Runtime.AgentMcpConfigurationList;
    };
    memories: {
      mode: 'query';
      input: {
        filter?: AgentMemoriesInput_MemoriesFilter;
        query?: string | null;
        includeExpired?: boolean;
        offset?: number;
        limit?: number | null;
      };
      output: {
        entries: AgentMemoriesOutput_MemoryRecord[];
        total: number;
        nextOffset?: number | null;
        pinnedCount?: number;
        maxPinned?: number;
      };
    };
    memory: {
      mode: 'query';
      input: {
        id: string;
      };
      output: AgentMemoryOutput_MemoryRecord | null;
    };
    metadata: {
      mode: 'mutation';
      input: Runtime.AgentMetadata;
      output: Runtime.AgentMetadataResult;
    };
    model: {
      mode: 'query';
      input: Runtime.AgentModelRead;
      output: Runtime.AgentModelResult;
    };
    models: {
      mode: 'query';
      input: Runtime.AgentModelsRead;
      output: Runtime.AgentModelsPage;
    };
    observe: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentObservation;
    };
    openBaka: {
      mode: 'mutation';
      /**
       * Open this installation's Baka Session, creating it on first use.
       */
      input: {
        /**
         * Deprecated wire field retained for client compatibility; ignored on Baka creation
         * because the Baka workspace is always fixed to the user's home directory.
         */
        workspace?: Runtime.AgentWorkspaceSelection | null;
        title?: string | null;
      };
      output:
        | {
            kind: 'opened';
            sessionId: string;
            created: boolean;
          }
        | {
            kind: 'rejected';
            reason: AgentOpenBakaOutput_AgentBakaRejection;
          };
    };
    pendingInteractions: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentPendingInteractions;
    };
    polishDictation: {
      mode: 'mutation';
      input: {
        rawText: string;
      };
      output: {
        text: string;
        rawText: string;
        polished: boolean;
      };
    };
    predictNextMessage: {
      mode: 'mutation';
      input: {
        sessionId: string;
        expectedTurnId: string;
        trigger: AgentPredictNextMessageInput_AgentPredictionTrigger;
      };
      output: {
        sourceTurnId: string;
        policyRevision: number;
        suggestion?: string | null;
      };
    };
    prepareCheckpoint: {
      mode: 'mutation';
      /**
       * Prepare exactly the checkpoint selected by the target Host's execution grant.
       * No live Session or execution is created by this operation.
       */
      input: {
        sessionId: string;
        parent: string;
        /**
         * Permit materializing the repository history and index at this destination.
         */
        includeGit?: boolean;
      };
      output: {
        operation: string;
        sessionId: string;
        logicalSessionId: string;
        head: AgentPrepareCheckpointOutput_AgentHistoryCheckpointHead;
        path: string;
        workspace: AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceSnapshot | null;
      };
    };
    previewHistoryCheckpoint: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: {
        rootSessionId: string;
        subtreeDigest: string;
        sessions: AgentPreviewHistoryCheckpointOutput_AgentHistoryCheckpointSession[];
      };
    };
    previewRoomInvite: {
      mode: 'query';
      input: {
        uri: string;
      };
      output: {
        title: string;
        hostName: string;
        homeRootId: string;
        roomId: string;
        mode: AgentPreviewRoomInviteOutput_AgentRoomInviteMode;
        expiresAtMs: number;
        directOnly: boolean;
        membershipId?: string | null;
        sessionId?: string | null;
        needsRouteRefresh?: boolean;
      };
    };
    previewSpreadsheet: {
      mode: 'query';
      /**
       * One bounded spreadsheet preview page (.xlsx / .xlsm / .xls / .xlsb / .ods).
       * A version is a consistency precondition, never read authority.
       */
      input: {
        sessionId: string;
        path: AgentPreviewSpreadsheetInput_AgentFileReadTarget;
        sheet?: string | null;
        rowOffset?: number;
        rowLimit?: number;
        expectedVersion?: string | null;
      };
      /**
       * Result of a bounded spreadsheet preview query.
       */
      output:
        | {
            kind: 'ready';
            version: string;
            fileBytes: number;
            sheets: string[];
            totalSheets: number;
            sheetsTruncated: boolean;
            activeSheet: string;
            activeSheetIndex: number;
            headers: string[];
            rows: string[][];
            rowOffset: number;
            totalRows: number;
            totalCols: number;
            rowsTruncated: boolean;
            colsTruncated: boolean;
            omittedRows: number;
            omittedCols: number;
            cellsTruncated: boolean;
          }
        | {
            kind: 'version_mismatch';
            currentVersion: string;
            totalBytes: number;
          }
        | {
            kind: 'too_large';
            bytes: number;
            maxBytes: number;
          }
        | {
            kind: 'invalid';
            reason: AgentPreviewSpreadsheetOutput_AgentSpreadsheetInvalidReason;
            bytes: number;
          }
        | {
            kind: 'absent';
          }
        | {
            kind: 'unsupported';
            fileKind: AgentPreviewSpreadsheetOutput_AgentFileKind;
          };
    };
    project: {
      mode: 'mutation';
      input: Runtime.AgentProjectChange;
      output: Runtime.AgentProjectResult;
    };
    projectMcp: {
      mode: 'query';
      input: {
        sessionId: string;
      };
      output:
        | {
            kind: 'absent';
          }
        | {
            kind: 'configuration';
            path: string;
            revision: string;
            trusted: boolean;
            declined?: boolean;
            servers: AgentProjectMcpOutput_AgentMcpServerView[];
            disabled: string[];
          };
    };
    projects: {
      mode: 'query';
      input: Runtime.AgentProjectsRead;
      output: Runtime.AgentProjectsPage;
    };
    publishCheckpoint: {
      mode: 'mutation';
      input: {
        sessionId: string;
        expectedRevision: string | null;
        /**
         * Membership confirmation returned by previewHistoryCheckpoint, not a live revision.
         */
        confirmedSubtreeDigest: string;
        /**
         * Null captures history only. Otherwise the caller explicitly selects the
         * Workspace consistency guarantee; other applications are never fenced.
         */
        workspaceConsistency: AgentPublishCheckpointInput_AgentCheckpointWorkspaceConsistency | null;
        /**
         * Explicitly include repository history and staged content in the workspace.
         */
        includeGit?: boolean;
      };
      output: {
        state: AgentPublishCheckpointOutput_AgentHistoryCheckpointState;
        /**
         * Source-certified eligibility of this exact snapshot, not execution authority.
         */
        continuation: AgentPublishCheckpointOutput_AgentCheckpointContinuation;
        /**
         * Cleanup failure does not undo a successful publication.
         */
        cleanupPending: boolean;
        workspace?: AgentPublishCheckpointOutput_AgentCheckpointWorkspaceNotice | null;
      };
    };
    queue: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentQueue;
    };
    queueMessage: {
      mode: 'query';
      input: Runtime.AgentQueueMessage;
      output: Runtime.AgentQueueMessageResult;
    };
    quickToolsApplyResult: {
      mode: 'query';
      /**
       * Reports the local CAS + shortcut registration result for a direct apply event.
       */
      input: {
        clientId: string;
        requestId: string;
        result: AgentQuickToolsApplyResultInput_QuickToolsSettingsAnswer;
      };
      output: {
        accepted: boolean;
      };
    };
    quickToolsConnect: {
      mode: 'subscription';
      /**
       * Opens a desktop-client lifetime subscription that registers the client's in-memory
       * QuickTools snapshot and receives direct apply commands when permitted.
       */
      input: {
        clientId: string;
        platform: AgentQuickToolsConnectInput_QuickToolsPlatform;
        revision: number;
        settings: AgentQuickToolsConnectInput_QuickToolsPreferences;
        commands?: AgentQuickToolsConnectInput_QuickToolCommandInfo[];
      };
      output:
        | {
            kind: 'connected';
            clientId: string;
            revision: number;
          }
        | {
            kind: 'apply';
            requestId: string;
            expectedRevision: number;
            expectedBefore: AgentQuickToolsConnectOutput_QuickToolsPreferences;
            changes: AgentQuickToolsConnectOutput_QuickToolsPreferenceChange[];
          };
    };
    quickToolsSync: {
      mode: 'query';
      /**
       * Refreshes the in-memory QuickTools snapshot for an already connected desktop client.
       */
      input: {
        clientId: string;
        platform: AgentQuickToolsSyncInput_QuickToolsPlatform;
        revision: number;
        settings: AgentQuickToolsSyncInput_QuickToolsPreferences;
        commands?: AgentQuickToolsSyncInput_QuickToolCommandInfo[];
      };
      output: {
        accepted: boolean;
        revision: number;
      };
    };
    readDocxPreview: {
      mode: 'query';
      /**
       * One bounded read-only OOXML (`.docx`) preview extraction request.
       */
      input: {
        sessionId: string;
        path: AgentReadDocxPreviewInput_AgentFileReadTarget;
      };
      /**
       * Extracted Markdown and metadata from an authorized `.docx` file.
       */
      output:
        | {
            kind: 'ready';
            version: string;
            rangeVersion: string;
            bytes: number;
            markdown: string;
            title?: string | null;
            author?: string | null;
            paragraphCount: number;
            wordCount: number;
            truncated: boolean;
          }
        | {
            kind: 'absent';
          }
        | {
            kind: 'changed';
          }
        | {
            kind: 'unsupported';
            fileKind: AgentReadDocxPreviewOutput_AgentFileKind;
          }
        | {
            kind: 'encrypted';
            bytes: number;
          }
        | {
            kind: 'invalid';
            bytes: number;
            reason: AgentReadDocxPreviewOutput_AgentDocxInvalidReason;
          };
    };
    readFile: {
      mode: 'subscription';
      /**
       * One bounded current-file capture. A version is a precondition, never read authority.
       */
      input: {
        sessionId: string;
        path: AgentReadFileInput_AgentFileReadTarget;
        expectedVersion?: string | null;
        /**
         * When true (e.g. inline Markdown image rendering), stop after sniffing the
         * header if the file is not a supported image instead of buffering and streaming text.
         */
        imageOnly?: boolean;
      };
      output: AgentReadFileOutput_AgentFileReadPart | null;
    };
    readFileRange: {
      mode: 'query';
      /**
       * One bounded byte-range read for binary preview (e.g. PDF pagination).
       * A version is a consistency precondition, never read authority.
       */
      input: {
        sessionId: string;
        path: AgentReadFileRangeInput_AgentFileReadTarget;
        offset: number;
        limit: number;
        expectedVersion?: string | null;
      };
      /**
       * Result of a bounded byte-range read.
       * Offsets and byte counts refer to raw file bytes, not Base64 string lengths.
       */
      output:
        | {
            kind: 'ready';
            dataBase64: string;
            offset: number;
            bytesRead: number;
            totalBytes: number;
            eof: boolean;
            version: string;
            mimeType: string;
          }
        | {
            kind: 'version_mismatch';
            currentVersion: string;
            totalBytes: number;
          }
        | {
            kind: 'absent';
          }
        | {
            kind: 'unsupported';
            fileKind: Runtime.AgentFileKind;
          };
    };
    readHistoryCheckpoint: {
      mode: 'subscription';
      input: {
        sessionId: string;
        /**
         * Only the exact currently retained revision is readable; no latest fallback.
         */
        revision: string;
      };
      output: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointFrame | null;
    };
    readPatch: {
      mode: 'query';
      input: {
        execution: Runtime.AgentExecutionRead;
        offset: number;
      };
      output:
        | {
            kind: 'unavailable';
          }
        | {
            kind: 'ready';
            patch: AgentReadPatchOutput_AgentWorkspacePatch;
            offset: number;
            next: number | null;
            text: string;
          };
    };
    readRemoteImage: {
      mode: 'subscription';
      /**
       * One bounded, SSRF-checked public HTTPS raster image fetch for Stage preview.
       */
      input: {
        sessionId: string;
        url: string;
      };
      output: AgentReadRemoteImageOutput_AgentFileReadPart | null;
    };
    readRootResource: {
      mode: 'query';
      input: Runtime.ReadInput;
      output:
        | {
            kind: 'page';
            value: unknown;
          }
        | {
            kind: 'image';
            mimeType: string;
            data: string;
          }
        | {
            kind: 'audio';
            mimeType: string;
            data: string;
          };
    };
    realtimeCall: {
      mode: 'subscription';
      input: {
        mode?: AgentRealtimeCallInput_RealtimeCallMode;
        backend?: AgentRealtimeCallInput_RealtimeProtocol | null;
        connectionId?: string | null;
        model?: string | null;
        endpoint?: string | null;
        voice?: string | null;
        locale?: string | null;
        screen: boolean;
        test: boolean;
      };
      output:
        | {
            kind: 'ready';
            id: string;
            sidecarUserTranscript?: boolean;
            userText?: boolean;
          }
        | {
            kind: 'audio';
            data: string;
            output: AgentRealtimeCallOutput_Output;
          }
        | {
            kind: 'speakClause';
            id: string;
            output: AgentRealtimeCallOutput_Output;
            text: string;
          }
        | {
            kind: 'stopAudio';
          }
        | {
            kind: 'fcDecision';
            unit: number;
            state: AgentRealtimeCallOutput_FcTurnState;
          }
        | {
            kind: 'awaitPlayout';
            id: string;
            output: AgentRealtimeCallOutput_Output;
          }
        | {
            kind: 'caption';
            text: string;
            thinking: boolean;
          }
        | {
            kind: 'closed';
          };
    };
    realtimeConnections: {
      mode: 'query';
      input: {
        backend: Runtime.RealtimeProtocol;
      };
      output: AgentRealtimeConnectionsOutput_RealtimeConnection[];
    };
    realtimePush: {
      mode: 'query';
      input: {
        id: string;
        command: AgentRealtimePushInput_RealtimeCommand;
        [k: string]: unknown | undefined;
      };
      output: null;
    };
    recall: {
      mode: 'subscription';
      input: Runtime.RecallQuery;
      output: Runtime.AgentRecallPage;
    };
    requestSystemPermission: {
      mode: 'mutation';
      input: {
        sessionId: string;
        requestId: string;
        grant: Runtime.SystemPermissionGrant;
      };
      output: {
        outcome: AgentRequestSystemPermissionOutput_AgentSystemPermissionOutcome | null;
        grants: AgentRequestSystemPermissionOutput_AgentSystemPermissionState[];
        requestable: boolean;
      };
    };
    resolveFileLink: {
      mode: 'query';
      input: {
        sessionId: string;
        /**
         * Exact percent-decoded Markdown path bytes.
         */
        pathBytes: string;
      };
      /**
       * A file selected for reading. Only workspace paths are accepted by editing APIs.
       */
      output:
        | Runtime.WorkspacePath
        | {
            absolute: string;
          };
    };
    resolveRevealTarget: {
      mode: 'query';
      input: {
        sessionId: string;
        path: AgentResolveRevealTargetInput_FileReadPath;
      };
      output: string;
    };
    respond: {
      mode: 'mutation';
      input: Runtime.AgentInteractionRespond;
      output: Runtime.AgentInteractionResult;
    };
    respondBakaChoice: {
      mode: 'mutation';
      /**
       * Submit the user's decision for a Baka inline choice card.
       */
      input: {
        utteranceId?: Runtime.FactId | null;
        sessionId: string;
        sequence: number;
        choiceId: string;
        selectedOptionIds?: string[];
        note?: string | null;
      };
      /**
       * Atomic settlement outcome for `agent.respondBakaChoice`.
       */
      output:
        | {
            kind: 'resolved';
            sequence: number;
            choiceId: string;
            resolution: AgentRespondBakaChoiceOutput_AgentBakaChoiceResolution;
            messageId: string;
            choiceResolutionRevision: number;
          }
        | {
            kind: 'already_resolved';
            sequence: number;
            choiceId: string;
            resolution: AgentRespondBakaChoiceOutput_AgentBakaChoiceResolution;
            choiceResolutionRevision?: number | null;
          }
        | {
            kind: 'rejected';
            reason: AgentRespondBakaChoiceOutput_AgentSendRejection;
          };
    };
    restoreSessionCheckpoint: {
      mode: 'mutation';
      /**
       * Restore files into a new child of a selected directory and rebind the same,
       * unchanged local Session. It never starts a model/tool call or rewinds history.
       */
      input: {
        includeGit?: boolean;
        checkpoint: AgentRestoreSessionCheckpointInput_AgentHistoryCheckpointRead;
        /**
         * Absolute parent path. The Host captures and validates its directory identity.
         */
        parent: string;
        permissions: AgentRestoreSessionCheckpointInput_AgentWorkspacePermissions;
        backend: AgentRestoreSessionCheckpointInput_AgentBackendPreference;
        acceptExternalWritersRisk: boolean;
      };
      output: {
        operation: string;
        sessionId: string;
        sessionRevision: number;
        head: AgentRestoreSessionCheckpointOutput_AgentHistoryCheckpointHead;
        workspace: AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceSnapshot;
        path: string;
      };
    };
    revokeRoomInvite: {
      mode: 'mutation';
      input: {
        sessionId: string;
        inviteId: string;
      };
      output: boolean;
    };
    role: {
      mode: 'query';
      input: {
        slug: Runtime.RoleSlug;
        location?: Runtime.RoleLocation | null;
        sessionId?: string | null;
        workspace?: Runtime.AgentWorkspaceSelection | null;
      };
      output: AgentRoleOutput_RoleDetail | null;
    };
    roles: {
      mode: 'query';
      input: {
        sessionId?: string | null;
        workspace?: Runtime.AgentWorkspaceSelection | null;
      };
      output: {
        revision: number;
        roles: AgentRolesOutput_RoleSummary[];
        writableLocations: AgentRolesOutput_RoleLocation[];
      };
    };
    roomCore: {
      mode: 'query';
      input: {
        sessionId: string;
      };
      output: {
        layout: AgentRoomCoreOutput_RoomLayout;
        actors: AgentRoomCoreOutput_ActorProfile[];
        [k: string]: unknown | undefined;
      };
    };
    roomInvites: {
      mode: 'query';
      input: {
        sessionId: string;
      };
      output: {
        invites: AgentRoomInvitesOutput_AgentActiveRoomInvite[];
        directOnly: boolean;
      };
    };
    roomManage: {
      mode: 'mutation';
      input: {
        sessionId: string;
        action: AgentRoomManageInput_AgentRoomManageAction;
      };
      output:
        | {
            kind: 'removal_preview';
            exclusiveSessionIds: string[];
            externalHumanCount: number;
          }
        | {
            kind: 'core';
            core: AgentRoomManageOutput_RoomCore;
          }
        | {
            kind: 'layout_updated';
            layout: AgentRoomManageOutput_RoomLayout;
          }
        | {
            kind: 'topic_updated';
            topic: string;
          }
        | {
            kind: 'default_responder_updated';
            defaultResponder?: string | null;
          }
        | {
            kind: 'muted_updated';
            muted: boolean;
          }
        | {
            kind: 'members_added';
            added: string[];
          }
        | {
            kind: 'members_removed';
            removed: string[];
            archived: string[];
            promoted: string[];
          }
        | {
            kind: 'reaction_updated';
            messageId: string;
            emoji: string;
            present: boolean;
          }
        | {
            kind: 'pin_updated';
            messageId: string;
            pinned: boolean;
          }
        | {
            kind: 'message_updated';
            message: AgentRoomManageOutput_AgentRoomMessage;
          }
        | {
            kind: 'guest_member_renamed';
            membershipId: string;
            humanDisplayName: string;
            agentTitle?: string | null;
          }
        | {
            kind: 'member_renamed';
            rootId?: string | null;
            sessionId: string;
            displayName?: string | null;
            title: string;
          }
        | {
            kind: 'member_avatar_updated';
            target: AgentRoomManageOutput_AgentRoomAvatarTarget;
            avatarId?: string | null;
          }
        | {
            kind: 'guest_agent_updated';
            membershipId: string;
            localSessionId?: string | null;
            agentTitle?: string | null;
          }
        | {
            kind: 'message_stopped';
            message: AgentRoomManageOutput_AgentRoomMessage;
            retracted: string[];
            stopped: string[];
            skippedShared: string[];
          };
    };
    roomPost: {
      mode: 'mutation';
      input: {
        sessionId: string;
        text: string;
        mentions?: string[];
        replyTo?: string | null;
      };
      output: Runtime.AgentSendResult;
    };
    roomSearch: {
      mode: 'query';
      input: {
        sessionId: string;
        query: string;
        limit?: number | null;
        beforeSequence?: number | null;
      };
      output: {
        items: AgentRoomSearchOutput_AgentRoomSearchMatch[];
        nextBeforeSequence?: number | null;
      };
    };
    roomSpaceAct: {
      mode: 'mutation';
      input: {
        roomId: string;
        spaceId?: string | null;
        action: string;
        params?: {
          [k: string]: unknown | undefined;
        };
        turn?: string | null;
      };
      output: {
        ok: boolean;
        roomId: string;
        spaceId: string;
        result?: unknown;
        error?: string | null;
        code?: string | null;
        turn?: string | null;
        view?: unknown;
        legalActions?: unknown[] | null;
      };
    };
    roomSpaceConnect: {
      mode: 'subscription';
      input: {
        roomId: string;
        spaceId: string;
      };
      output:
        | {
            kind: 'asset';
            path: string;
            sha256: string;
            data: string;
            chunkIndex?: number;
            chunkCount?: number;
          }
        | {
            kind: 'connected';
            token: string;
            roomId: string;
            spaceId: string;
            uiSource: string;
            contentHash: string;
            capabilities: string[];
            isGuest: boolean;
            mediaSocket?: string | null;
            uiRuntime?: Runtime.RoomSpaceUiRuntime;
            uiEntry?: string | null;
            isCommunity?: boolean;
          }
        | {
            kind: 'message';
            payload: unknown;
          }
        | {
            kind: 'binary';
            data: string;
          }
        | {
            kind: 'error';
            message: string;
          }
        | {
            kind: 'closed';
            reason?: string | null;
          };
    };
    roomSpaceObserve: {
      mode: 'query';
      input: {
        roomId: string;
        spaceId?: string | null;
      };
      output: {
        audienceCount?: number | null;
        roomId: string;
        spaceId: string;
        seatId: string;
        turn: string;
        view: unknown;
        legalActions: unknown[];
        events?: unknown[];
        droppedEventCount?: number | null;
      };
    };
    roomSpaceSend: {
      mode: 'query';
      input:
        | {
            kind: 'message';
            token: string;
            payload: unknown;
          }
        | {
            kind: 'binary';
            token: string;
            data: string;
          };
      output: {
        ok: boolean;
      };
    };
    roomState: {
      mode: 'query';
      input: {
        sessionId: string;
      };
      output: {
        sessionId: string;
        topic: string;
        defaultResponder?: string | null;
        ownerDisplayName?: string | null;
        ownerAvatarId?: string | null;
        muted?: boolean;
        members: AgentRoomStateOutput_AgentRoomMember[];
        pinned: AgentRoomStateOutput_AgentRoomMessage[];
        layout?: AgentRoomStateOutput_RoomLayout | null;
      };
    };
    sample: {
      mode: 'mutation';
      input: {
        system?: string | null;
        /**
         * @minItems 1
         */
        messages: [AgentSampleInput_AgentSampleMessage, ...AgentSampleInput_AgentSampleMessage[]];
        sessionId?: string | null;
        model?: AgentSampleInput_ModelSelection | null;
        thinkingLevel?: AgentSampleInput_AgentSampleThinking | null;
        maxTokens?: number | null;
      };
      /**
       * Durable completion payload of an accounted model sampling mutation.
       */
      output: {
        modelId: string;
        text: string;
        finishReason: AgentSampleOutput_ModelFinishReason;
        usage: AgentSampleOutput_ModelUsage;
        durationMs: number;
      };
    };
    saveFile: {
      mode: 'mutation';
      input: {
        sessionId: string;
        path: Runtime.WorkspacePath;
        expectedVersion: string;
      };
      output:
        | {
            kind: 'saved';
            version: string;
          }
        | {
            kind: 'conflict';
          };
    };
    saveGitHubToken: {
      mode: 'mutation';
      input: {
        host: string;
      };
      output:
        | {
            kind: 'updated';
            auth: AgentSaveGitHubTokenOutput_AgentGitHubAuthStatus;
          }
        | {
            kind: 'invalid_token';
          };
    };
    saveRole: {
      mode: 'mutation';
      input: {
        hostCapabilityCeiling?: AgentSaveRoleInput_HostCapabilities | null;
        slug: AgentSaveRoleInput_RoleSlug;
        location: AgentSaveRoleInput_RoleLocation;
        sessionId?: string | null;
        workspace?: AgentSaveRoleInput_AgentWorkspaceSelection | null;
        expectedDigest?: string | null;
        renameFrom?: AgentSaveRoleInput_RoleSlug | null;
        name: string;
        description?: string;
        instruction?: string;
        backend?: AgentSaveRoleInput_RoleBackend | null;
        permissions?: AgentSaveRoleInput_RolePermissions;
        workspaceMode?: AgentSaveRoleInput_RoleWorkspace;
        skills?: string[];
        enabled?: boolean;
      };
      output:
        | {
            kind: 'saved';
            role: AgentSaveRoleOutput_RoleDetail;
          }
        | {
            kind: 'deleted';
            slug: AgentSaveRoleOutput_RoleSlug;
            location: AgentSaveRoleOutput_RoleLocation;
          }
        | {
            kind: 'notFound';
          }
        | {
            kind: 'conflict';
            actualDigest: string;
          }
        | {
            kind: 'slugConflict';
          }
        | {
            kind: 'invalidInput';
            field: string;
          }
        | {
            kind: 'locationUnavailable';
          }
        | {
            kind: 'permissionDenied';
          }
        | {
            kind: 'backendUnavailable';
          }
        | {
            kind: 'thinkingLevelUnavailable';
          };
    };
    schedule: {
      mode: 'mutation';
      input: Runtime.AgentScheduleChange;
      output: Runtime.AgentScheduleResult;
    };
    schedules: {
      mode: 'query';
      input: Runtime.AgentScheduleRead;
      output: Runtime.AgentSchedules;
    };
    search: {
      mode: 'query';
      input: Runtime.AgentHistorySearch;
      output: Runtime.AgentHistorySearchPage;
    };
    selectBackend: {
      mode: 'mutation';
      input: Runtime.AgentSelectBackend;
      output: Runtime.AgentMetadataResult;
    };
    selectWorkspace: {
      mode: 'query';
      /**
       * A directory on the Host: an absolute path, `~` standing for the home
       * directory, outside Maka's private state.
       */
      input: {
        path: string;
      };
      output: Runtime.AgentWorkspace | null;
    };
    send: {
      mode: 'mutation';
      input: Runtime.AgentSend;
      output: Runtime.AgentSendResult;
    };
    sessionCheckpointRestoreReceipt: {
      mode: 'query';
      input: {
        reference: AgentSessionCheckpointRestoreReceiptInput_RecoveryRef;
        input: AgentSessionCheckpointRestoreReceiptInput_AgentSessionCheckpointRestore;
      };
      output: {
        operation?: AgentSessionCheckpointRestoreReceiptOutput_OperationObservation | null;
        restore?: AgentSessionCheckpointRestoreReceiptOutput_AgentSessionCheckpointRestored | null;
      };
    };
    sessionCreate: {
      mode: 'mutation';
      input: {
        /**
         * Optional narrowing within the caller's authority. Omit to inherit the caller's host capabilities.
         */
        hostCapabilities?: AgentSessionCreateInput_HostCapabilities;
        /**
         * Root that will own the new Session. Workspace paths are resolved there.
         */
        targetRoot?: string | null;
        /**
         * Revision of the material the caller used to prepare this Session.
         */
        sourceRevision?: string | null;
        /**
         * Digest of an optional patch prepared by the caller.
         */
        patchDigest?: string | null;
        title: string;
        kind?: AgentSessionCreateInput_AgentSessionKind | null;
        /**
         * Baka only, for new Agent conversations. Defaults to delegated. Use direct when the user will work with the Agent directly.
         */
        workMode?: AgentSessionCreateInput_AgentWorkMode | null;
        labels?: string[];
        workspace?: AgentSessionCreateInput_AgentSessionWorkspaceTarget | null;
        role?: AgentSessionCreateInput_RoleSlug | null;
        roleLocation?: AgentSessionCreateInput_RoleLocation | null;
        backend?: AgentSessionCreateInput_AgentBackendPreference | null;
        automaticTitle?: boolean | null;
        tools?: string[] | null;
        /**
         * Optional conversation-specific instructions appended after workspace and role rules.
         */
        systemPrompt?: string | null;
        /**
         * Seed the new conversation from an existing Session prefix instead of starting empty.
         */
        forkFrom?: AgentSessionCreateInput_AgentSessionForkFrom | null;
      };
      output:
        | {
            kind: 'created';
            session: Runtime.AgentSession;
          }
        | {
            kind: 'forked';
            session: Runtime.AgentSession;
          }
        | {
            kind: 'revision_conflict';
            expected: number;
            actual: number;
          }
        | {
            kind: 'rejected';
            reason: Runtime.AgentRejection;
          };
    };
    sessionGroups: {
      mode: 'query';
      input: {};
      output: {
        revision: string;
        groups: AgentSessionGroupsOutput_AgentSessionGroup[];
      };
    };
    sessionList: {
      mode: 'query';
      input: {
        /**
         * Optional peer Root ID (64-char hex) to list non-private Sessions on another computer.
         */
        rootId?: string | null;
        kind?: AgentSessionListInput_AgentSessionKind | null;
        scope?: AgentSessionListInput_AgentSessionToolScope;
        /**
         * Optional parent Session ID when scope is "children"; defaults to your own Session.
         */
        parentSessionId?: string | null;
        /**
         * Case-insensitive substring matched against title or workspace path.
         */
        query?: string | null;
        workspacePath?: string | null;
        activity?: AgentSessionListInput_AgentSessionActivity | null;
        limit?: number | null;
        cursor?: string | null;
      };
      output: {
        sessions: AgentSessionListOutput_AgentSessionSummary[];
        nextCursor?: string | null;
        /**
         * Other computers enrolled on the same Maka Server (returned on local listings).
         */
        peers?: AgentSessionListOutput_AgentRemotePeerSummary[];
      };
    };
    sessionManage: {
      mode: 'mutation';
      input: {
        /**
         * Required except for join_room, which defaults to the caller.
         */
        sessionId?: string | null;
        action: AgentSessionManageInput_AgentSessionManageAction;
      };
      output:
        | {
            kind: 'room_invite_created';
            inviteId: string;
            uri: string;
          }
        | {
            kind: 'room_invite_revoked';
          }
        | {
            kind: 'room_joined';
            sessionId: string;
            membershipId: string;
          }
        | {
            kind: 'room_left';
          }
        | {
            kind: 'updated';
            session: AgentSessionManageOutput_AgentSessionSummary;
          }
        | {
            kind: 'removed';
            sessionId: string;
          }
        | {
            kind: 'queue_edited';
            result: AgentSessionManageOutput_AgentQueueMutationResult;
          }
        | {
            kind: 'continuation_started';
            execution: AgentSessionManageOutput_AgentExecution;
          }
        | {
            kind: 'continuation_rejected';
            reason: AgentSessionManageOutput_AgentContinuationRejection;
          }
        | {
            kind: 'room_updated';
            result: AgentSessionManageOutput_AgentRoomManageResult;
          }
        | {
            kind: 'revision_conflict';
            expected: number;
            actual: number;
          }
        | {
            kind: 'rejected';
            reason: AgentSessionManageOutput_AgentRejection;
          };
    };
    sessionMcp: {
      mode: 'subscription';
      /**
       * Client-provided MCP servers whose lifetime is the original subscription.
       * Configurations and credentials are never saved as installation settings.
       */
      input: {
        sessionId: string;
        servers: Runtime.McpServerConfiguration[];
      };
      output: {
        tools: string[];
      };
    };
    sessionMetadata: {
      mode: 'query';
      input: {
        sessionIds: string[];
      };
      output: {
        sessions: AgentSessionMetadataOutput_AgentSessionMetadataItem[];
        [k: string]: unknown | undefined;
      };
    };
    sessionRead: {
      mode: 'query';
      input: {
        /**
         * Target Session or Room ID. Omit to inspect your own Session.
         */
        sessionId?: string | null;
        view?: AgentSessionReadInput_AgentSessionTranscriptView;
        position?: AgentSessionReadInput_AgentSessionWindowPosition | null;
        /**
         * Opaque pagination token from beforeCursor, afterCursor or a source page's next.
         */
        cursor?: string | null;
        /**
         * Jump to a Room post, or use view "source" to read your own delivered worker answer.
         */
        messageId?: string | null;
        anchor?: AgentSessionReadInput_AgentRoomAnchorMode | null;
        /**
         * Full-text search within a Room; returns matching posts with snippets.
         */
        searchQuery?: string | null;
        /**
         * Exact historical row lookup emitted by Recall or Code Mode cell references.
         */
        row?: AgentSessionReadInput_AgentSessionRowLookup | null;
      };
      output:
        | AgentSessionReadOutput_AgentSessionReadOutput
        | AgentSessionReadOutput_AgentSessionSourcePage;
    };
    sessionSend: {
      mode: 'mutation';
      input: {
        /**
         * Owning Root, or use a Root-qualified Session URI in sessionId.
         */
        rootId?: string | null;
        sessionId: string;
        message: string;
        /**
         * Defaults to steer (injects cleanly at the next step boundary without aborting in-flight tools).
         * Pass queue to wait until the current turn finishes before delivering.
         */
        delivery?: AgentSessionSendInput_AgentSendDelivery | null;
        /**
         * Agent to worker defaults to notify_caller. Use none to silence completion notifications. Baka may use deliver_to_user for a self-contained user request to a delegated worker. Queue the task separately. The Host delivers its successful final text to the original chat without waking Baka. Other outcomes follow normal review.
         */
        onComplete?: AgentSessionSendInput_AgentSessionNotifyMode | null;
        backend?: AgentSessionSendInput_AgentBackendPreference | null;
        expectedRunId?: AgentSessionSendInput_RunId | null;
        attachments?: string[];
        /**
         * Agent member or Session IDs to wake when posting in a Room; plain-text `@Name` in `message` does not wake members.
         */
        mentions?: string[];
        /**
         * Existing Room messageId being replied to.
         */
        replyTo?: string | null;
      };
      output: Runtime.AgentSendResult;
    };
    sessionStop: {
      mode: 'mutation';
      input: {
        sessionId: string;
        /**
         * Optional exact Run ID guard; omit to stop whichever Run is currently active.
         */
        runId?: Runtime.RunId | null;
      };
      output: {
        requested: boolean;
        runId?: Runtime.RunId | null;
      };
    };
    sessionWorkspaceAvailable: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: boolean;
    };
    setCompactionPrompt: {
      mode: 'mutation';
      input: {
        sessionId: string;
        expectedRevision: number;
        prompt: string | null;
      };
      output: Runtime.AgentMetadataResult;
    };
    setProjectMcpDecision: {
      mode: 'mutation';
      input: {
        workspace: AgentSetProjectMcpDecisionInput_AgentWorkspace;
        revision: string;
        decision: AgentSetProjectMcpDecisionInput_AgentProjectMcpDecisionInput;
      };
      output:
        | {
            kind: 'saved';
          }
        | {
            kind: 'changed';
          };
    };
    setReplyStarred: {
      mode: 'mutation';
      input: Runtime.AgentSetReplyStarred;
      output: boolean;
    };
    setSystemPrompt: {
      mode: 'mutation';
      input: {
        sessionId: string;
        expectedRevision: number;
        prompt: string | null;
      };
      output: Runtime.AgentMetadataResult;
    };
    skillCandidates: {
      mode: 'query';
      /**
       * Read-only suggestions resolved against the selected completion context.
       */
      input: {
        target: Runtime.AgentCompletionTarget;
        backend: Runtime.AgentBackendPreference;
        query: string;
      };
      output: {
        revision?: string | null;
        skills: AgentSkillCandidatesOutput_AgentSkillCandidate[];
        [k: string]: unknown | undefined;
      };
    };
    snapshotPatch: {
      mode: 'mutation';
      input: Runtime.AgentExecutionRead;
      output:
        | {
            kind: 'unavailable';
          }
        | {
            kind: 'busy';
          }
        | {
            kind: 'changed';
          }
        | {
            kind: 'ready';
            patch: AgentSnapshotPatchOutput_AgentWorkspacePatch;
          };
    };
    source: {
      mode: 'query';
      input: Runtime.AgentHistorySourceRead;
      output: Runtime.AgentHistorySourcePage;
    };
    starredReplies: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentStarredReplies;
    };
    stop: {
      mode: 'mutation';
      input: Runtime.AgentStop;
      output: Runtime.AgentStopped;
    };
    submitMessage: {
      mode: 'mutation';
      input: {
        sessionId: string;
        idempotencyKey?: string | null;
        message: string;
        attachments?: string[];
        backend?: Runtime.AgentBackendPreference | null;
      };
      output:
        | {
            kind: 'queued';
            messageId: string;
          }
        | {
            kind: 'duplicate';
            messageId: string;
          };
    };
    systemPermissionStatus: {
      mode: 'query';
      input: Runtime.AgentInteractionRead;
      output: {
        outcome: AgentSystemPermissionStatusOutput_AgentSystemPermissionOutcome | null;
        grants: AgentSystemPermissionStatusOutput_AgentSystemPermissionState[];
        requestable: boolean;
      };
    };
    systemPrompt: {
      mode: 'query';
      input: Runtime.AgentSessionRead;
      output: {
        revision: number;
        prompt: string | null;
      };
    };
    testExternalAcpAgent: {
      mode: 'mutation';
      input: Runtime.AgentExternalAcpTestRead;
      output: Runtime.AgentExternalAcpTestResult;
    };
    testScheduleScript: {
      mode: 'mutation';
      input: {
        sessionId: string;
        source: string;
        taskId?: string | null;
      };
      output: {
        ok: boolean;
        triggered?: boolean | null;
        stdout: string;
        stderr: string;
        error?: string | null;
        durationMs: number;
      };
    };
    toolImage: {
      mode: 'query';
      input: Runtime.AgentToolImageRead;
      output: Runtime.AgentToolImagePage;
    };
    tools: {
      mode: 'query';
      input: {};
      output: Runtime.AgentToolNames;
    };
    trustProjectMcp: {
      mode: 'mutation';
      input: {
        sessionId: string;
        revision: string;
      };
      output:
        | {
            kind: 'trusted';
          }
        | {
            kind: 'changed';
          };
    };
    updateGlobalInstructions: {
      mode: 'mutation';
      input: Runtime.AgentGlobalInstructionsUpdate;
      output: Runtime.AgentGlobalInstructionsUpdated;
    };
    uploadAttachment: {
      mode: 'mutation';
      input: Runtime.AgentUploadAttachment;
      output: Runtime.AgentAttachmentUploadResult;
    };
    watch: {
      mode: 'subscription';
      input: Runtime.AgentWatch;
      output: Runtime.AgentDeliveryPage;
    };
    watchBakaOutbox: {
      mode: 'subscription';
      input: {
        callId?: Runtime.RunId | null;
        /**
         * Return messages with a sequence greater than this cursor, oldest first.
         */
        after?: number;
        /**
         * Return the newest messages strictly before this sequence, ordered oldest first.
         */
        before?: number | null;
        /**
         * Return the newest messages at the tail of the outbox, ordered oldest first.
         */
        tail?: boolean;
        /**
         * Most messages to return, at most 100. Zero reads only the head
         * (`sessionId` and `through`).
         */
        limit?: number;
        /**
         * Read this Session's records instead of the current Baka's, so a Baka that was
         * replaced can still be read. Reading grants nothing: only the current Baka
         * speaks.
         */
        sessionId?: string | null;
      };
      output: {
        calls?: AgentWatchBakaOutboxOutput_CallSummary[];
        callRevision?: number;
        utterances?: AgentWatchBakaOutboxOutput_CallUtterance[];
        enabled: boolean;
        /**
         * The registered Baka Session, including while archived or awaiting replacement.
         */
        sessionId?: string | null;
        /**
         * On the unscoped outbox, the Session that openBaka would reuse.
         */
        activeSessionId?: string | null;
        /**
         * Whether the Session that was read is, or once was, a Baka Session.
         */
        isBaka: boolean;
        /**
         * Highest sequence recorded so far; 0 when empty.
         */
        through: number;
        /**
         * Updates existing messages without advancing the unread cursor.
         */
        discoveryLink?: AgentWatchBakaOutboxOutput_AgentBakaDiscoveryLink | null;
        /**
         * Updates an existing message's inline choice resolution without advancing the unread cursor.
         */
        choiceResolution?: AgentWatchBakaOutboxOutput_AgentBakaChoiceResolutionUpdate | null;
        /**
         * Bounded ring buffer (up to 16 entries, ascending by revision) of recent in-place choice
         * resolutions (including dismissals) so watch coalescing applies multiple cards losslessly.
         */
        choiceResolutions?: AgentWatchBakaOutboxOutput_AgentBakaChoiceResolutionUpdate[];
        /**
         * Currently open choice cards (unresolved), ordered by sequence.
         */
        openChoices?: AgentWatchBakaOutboxOutput_AgentBakaOpenChoice[];
        /**
         * @maxItems 100
         */
        messages: AgentWatchBakaOutboxOutput_AgentBakaMessage[];
        /**
         * Durable, monotonic acknowledgement of messages actually shown to the user.
         */
        readThrough: number;
        /**
         * Earliest unread direct answer across all pages, including outside this window.
         */
        firstUnreadWorkerSequence?: number | null;
        /**
         * Latest `SendUser` text, bounded for list previews. Never internal model output.
         */
        preview: string;
        /**
         * Pass as `after` to read the next page; absent when caught up.
         */
        nextAfter?: number | null;
        /**
         * Pass as `before` to read an older page; absent once the start of the outbox is reached.
         */
        nextBefore?: number | null;
      };
    };
    watchBakaWorkItems: {
      mode: 'subscription';
      input: {};
      output: {
        sessionId?: string | null;
        items: AgentWatchBakaWorkItemsOutput_AgentWorkItem[];
      };
    };
    watchChecklist: {
      mode: 'subscription';
      input: Runtime.AgentChecklistRead;
      output: Runtime.AgentChecklist;
    };
    watchDesktopOverlay: {
      mode: 'subscription';
      input: {};
      output:
        | {
            kind: 'hidden';
          }
        | {
            kind: 'moved';
            seq: number;
            destination: AgentWatchDesktopOverlayOutput_DesktopMove;
          }
        | {
            kind: 'shown';
            target: AgentWatchDesktopOverlayOutput_DesktopTarget;
            attention: AgentWatchDesktopOverlayOutput_DesktopAttention;
            placement?: AgentWatchDesktopOverlayOutput_DesktopPlacement | null;
          };
    };
    watchDiagnostics: {
      mode: 'subscription';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentDiagnosticChange;
    };
    watchFiles: {
      mode: 'subscription';
      input: Runtime.AgentFileWatch;
      output: Runtime.AgentFileChange;
    };
    watchGoal: {
      mode: 'subscription';
      input: Runtime.AgentGoalRead;
      output: Runtime.AgentGoalView;
    };
    watchModels: {
      mode: 'subscription';
      input: {
        query?: string;
        limit?: number | null;
      };
      output: Runtime.AgentModelsPage;
    };
    watchRoles: {
      mode: 'subscription';
      input: {
        sessionId?: string | null;
        workspace?: Runtime.AgentWorkspaceSelection | null;
      };
      output: {
        revision: number;
        roles: AgentWatchRolesOutput_RoleSummary[];
        writableLocations: AgentWatchRolesOutput_RoleLocation[];
      };
    };
    watchRoom: {
      mode: 'subscription';
      input: {
        sessionId: string;
      };
      output: {
        through: number;
        revision: number;
        link?: AgentWatchRoomOutput_AgentRoomLink | null;
      };
    };
    watchSchedules: {
      mode: 'subscription';
      input: Runtime.AgentScheduleRead;
      output: Runtime.AgentSchedules;
    };
    watchSessionGroups: {
      mode: 'subscription';
      input: {};
      output: {
        revision: string;
        groups: AgentWatchSessionGroupsOutput_AgentSessionGroup[];
      };
    };
    watchSessionMetadata: {
      mode: 'subscription';
      input: {
        sessionIds: string[];
      };
      output: {
        sessions: AgentWatchSessionMetadataOutput_AgentSessionMetadataItem[];
        [k: string]: unknown | undefined;
      };
    };
    watchStarredReplies: {
      mode: 'subscription';
      input: Runtime.AgentSessionRead;
      output: Runtime.AgentStarredReplies;
    };
    watchWorkerProgress: {
      mode: 'subscription';
      input: Runtime.AgentWorkerProgressRead;
      output: Runtime.AgentWorkerProgressFrame;
    };
    withdrawSubmission: {
      mode: 'mutation';
      input: {
        sessionId: string;
        messageId: string;
      };
      output:
        | {
            kind: 'delivered';
          }
        | {
            kind: 'cancelled';
          };
    };
    work: {
      mode: 'query';
      input: Runtime.AgentWorkRead;
      output: Runtime.AgentWork;
    };
    workReadiness: {
      mode: 'query';
      input: Runtime.AgentWorkRead;
      /**
       * Metadata readiness only. Retirement also requires the actual Root work fence
       * held continuously through the caller's original pending-retirement commit.
       */
      output:
        | {
            kind: 'ready';
          }
        | {
            kind: 'pending';
          }
        | {
            kind: 'unavailable';
          };
    };
  };
  toolProvider: {
    callTool: {
      mode: 'mutation';
      input: {
        name: string;
        arguments: unknown;
        sessionId: string;
        workspacePath?: string | null;
      };
      output: {
        content: unknown;
        isError?: boolean;
        images?: ToolProviderCallToolOutput_AgentToolProviderImage[];
      };
    };
    listTools: {
      mode: 'query';
      input: {};
      output: {
        tools: ToolProviderListToolsOutput_AgentToolProviderTool[];
      };
    };
  };
  settings: {
    assistantPreferences: {
      mode: 'query';
      input: {};
      output: {
        predictions: SettingsAssistantPreferencesOutput_MessagePredictionSettings;
        defaultPredictionPrompt: string;
        language: SettingsAssistantPreferencesOutput_LanguagePreference | null;
        resolvedLanguage: SettingsAssistantPreferencesOutput_Language;
        compactionPrompt: string;
        defaultCompactionPrompt: string;
        revision: number;
        displayName: string;
        avatar: SettingsAssistantPreferencesOutput_ProfileAvatar | null;
        bakaAppearance: SettingsAssistantPreferencesOutput_BakaAppearance;
        workspaceInstructions: boolean;
        memory: SettingsAssistantPreferencesOutput_MemoryPolicy;
        defaultSandboxMode: SettingsAssistantPreferencesOutput_Mode;
        shell: SettingsAssistantPreferencesOutput_ShellPolicy;
        gitBashCandidates: string[];
        decisions: SettingsAssistantPreferencesOutput_DecisionPolicy;
        promptTemplates: SettingsAssistantPreferencesOutput_PromptTemplate[];
        imageGeneration: SettingsAssistantPreferencesOutput_ImageGenerationPolicy;
        imageGenerationChoices: SettingsAssistantPreferencesOutput_SettingsImageGenerationChoice[];
        imageGenerationResolved: SettingsAssistantPreferencesOutput_SettingsImageGenerationChoice | null;
        storageLifecycle: SettingsAssistantPreferencesOutput_StorageLifecyclePolicy;
        remoteModelSharing: SettingsAssistantPreferencesOutput_RemoteModelSharingPolicy;
        dictation: SettingsAssistantPreferencesOutput_DictationPolicy;
        bakaChoiceAutoExpire: SettingsAssistantPreferencesOutput_BakaChoiceAutoExpire;
      };
    };
    catalogModels: {
      mode: 'query';
      input: {
        query?: string;
        after?: SettingsCatalogModelsInput_CatalogModelReference;
      };
      output: {
        /**
         * @maxItems 16
         */
        models:
          | []
          | [SettingsCatalogModelsOutput_SettingsCatalogModel]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ]
          | [
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
              SettingsCatalogModelsOutput_SettingsCatalogModel,
            ];
        after: SettingsCatalogModelsOutput_CatalogModelReference | null;
      };
    };
    channelBumpGeneration: {
      mode: 'mutation';
      input: {
        id: string;
        expectedRevision: number;
      };
      output:
        | {
            kind: 'applied';
            revision: number;
            generation: number;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'conflict';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'rejected';
            [k: string]: unknown | undefined;
          };
    };
    channelPair: {
      mode: 'mutation';
      input: {
        id: string;
        expectedRevision: number;
        conversationId: string;
        senderId: string;
        decision: SettingsChannelPairInput_SettingsChannelPairingDecision;
        proactiveEnabled?: boolean | null;
      };
      output:
        | {
            kind: 'applied';
            revision: number;
            generation: number;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'conflict';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'rejected';
            [k: string]: unknown | undefined;
          };
    };
    channelQuery: {
      mode: 'query';
      input: {
        channelKind?: string | null;
      };
      output: {
        channels: SettingsChannelQueryOutput_SettingsChannel[];
        installations: SettingsChannelQueryOutput_SettingsChannelInstallation[];
      };
    };
    channelRemove: {
      mode: 'mutation';
      input: {
        id: string;
        expectedRevision: number;
      };
      output:
        | {
            kind: 'applied';
            revision: number;
            generation: number;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'conflict';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'rejected';
            [k: string]: unknown | undefined;
          };
    };
    channelSave: {
      mode: 'mutation';
      input: {
        id: string;
        expectedRevision: number;
        installationId: SettingsChannelSaveInput_InstanceId;
        providerPackage: string;
        channelKind: string;
        enabled: boolean;
        config: unknown;
        credential: SettingsChannelSaveInput_SettingsChannelCredentialAction;
        resetGeneration?: boolean;
        resetPairings?: boolean;
      };
      output:
        | {
            kind: 'applied';
            revision: number;
            generation: number;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'conflict';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'rejected';
            [k: string]: unknown | undefined;
          };
    };
    connectModelShare: {
      mode: 'mutation';
      /**
       * Ticket URI is delivered via the transient "ticket" resource attachment, never in durable JSON input.
       */
      input: {
        expectedShareId?: string | null;
      };
      output: {
        sourceId: string;
        shareId: string;
        providerRootId: string;
        providerPeerId: string;
        providerName: string;
        note: string;
        state: SettingsConnectModelShareOutput_ModelShareSourceStatus;
        connectionStatus: SettingsConnectModelShareOutput_ModelShareConnectionStatus;
        needsReconnectTicket: boolean;
        alsoInSameServer: boolean;
        scopeSummary: SettingsConnectModelShareOutput_ModelShareScopeSummary;
        expiresAtMs?: number | null;
        tokenLimit?: number | null;
        tokensUsed: number;
        createdAtMs: number;
        updatedAtMs: number;
        lastConnectedAtMs?: number | null;
      };
    };
    connection: {
      mode: 'query';
      input: {
        connectionId: string;
        revision?: number | null;
        /**
         * Opt in to the complete editing projection; credential reads stay narrow.
         */
        includeEditingFacts?: boolean;
      };
      output: Runtime.SettingsConnectionDetail;
    };
    connectionUsageLimits: {
      mode: 'query';
      input: Runtime.ConnectionVersionBasis;
      output:
        | {
            kind: 'ready';
            limits: SettingsConnectionUsageLimitsOutput_UsageLimit[];
          }
        | {
            kind: 'unsupported';
          }
        | {
            kind: 'superseded';
          }
        | {
            kind: 'authentication_required';
          }
        | {
            kind: 'usage_credential_required';
          }
        | {
            kind: 'unavailable';
          };
    };
    connections: {
      mode: 'query';
      input: Runtime.SettingsConnectionsRead;
      output: Runtime.SettingsConnectionsPage;
    };
    create: {
      mode: 'mutation';
      input: Runtime.CreateCatalogConnectionInput;
      output: Runtime.CatalogMutationResult;
    };
    createModelShareInvite: {
      mode: 'mutation';
      input: {
        scope: SettingsCreateModelShareInviteInput_ShareScope;
        note?: string | null;
        inviteTtlSecs?: number | null;
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
      };
      output: {
        shareId: string;
        status: SettingsCreateModelShareInviteOutput_ModelShareStatus;
        scope: SettingsCreateModelShareInviteOutput_ShareScope;
        scopeSummary: SettingsCreateModelShareInviteOutput_ModelShareScopeSummary;
        note: string;
        inviteExpiresAtMs: number;
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
        tokensUsed: number;
        createdAtMs: number;
        updatedAtMs: number;
        redeemedAtMs?: number | null;
        consumerPeerId?: string | null;
        consumerName: string;
        lastSeenAtMs?: number | null;
        revokedAtMs?: number | null;
        connected: boolean;
      };
    };
    credentialStatus: {
      mode: 'query';
      input: Runtime.CredentialVaultQueryInput;
      output: Runtime.CredentialVaultQueryResult;
    };
    deleteCredential: {
      mode: 'mutation';
      input: Runtime.DeleteCredentialInput;
      output: Runtime.CredentialMutationResult;
    };
    dictationConnections: {
      mode: 'query';
      input: {};
      output: SettingsDictationConnectionsOutput_DictationConnection[];
    };
    dictationStatus: {
      mode: 'query';
      input: {};
      output: {
        revision: number;
        policy: SettingsDictationStatusOutput_DictationPolicy;
        choices: SettingsDictationStatusOutput_SettingsDictationChoice[];
        resolved: SettingsDictationStatusOutput_SettingsDictationResolved | null;
        localNative?: SettingsDictationStatusOutput_SettingsDictationLocalNativeStatus | null;
        polishTarget?: SettingsDictationStatusOutput_SettingsDictationPolishTargetSummary | null;
      };
    };
    listModelShares: {
      mode: 'query';
      input: {};
      output: {
        shares: SettingsListModelSharesOutput_ModelShareSummary[];
        sources: SettingsListModelSharesOutput_ModelShareSourceSummary[];
      };
    };
    models: {
      mode: 'query';
      input: Runtime.SettingsModelsRead;
      output: Runtime.SettingsModelsPage;
    };
    network: {
      mode: 'query';
      input: {};
      output: Runtime.SettingsNetworkSnapshot;
    };
    previewModelShare: {
      mode: 'query';
      input: {
        uri: string;
      };
      output: {
        shareId: string;
        providerName: string;
        providerRootId: string;
        providerPeerId: string;
        note?: string | null;
        scopeSummary: SettingsPreviewModelShareOutput_ModelShareScopeSummary;
        inviteExpiresAtMs: number;
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
        tokensUsed: number;
        expired: boolean;
        isSelf: boolean;
        existingSourceId?: string | null;
        alsoInSameServer: boolean;
      };
    };
    prices: {
      mode: 'query';
      input: Runtime.PricingQuery;
      output:
        | {
            kind: 'page';
            revision: number;
            offset: number;
            entries: Runtime.PricingEntry[];
            nextOffset: number | null;
          }
        | {
            kind: 'revision_changed';
            expectedRevision: number;
            actualRevision: number;
          };
    };
    providers: {
      mode: 'query';
      input: Runtime.SettingsProvidersRead;
      output: Runtime.SettingsProvidersPage;
    };
    reissueModelShareInvite: {
      mode: 'mutation';
      input: {
        shareId: string;
        inviteTtlSecs?: number | null;
      };
      output: {
        shareId: string;
        status: SettingsReissueModelShareInviteOutput_ModelShareStatus;
        scope: SettingsReissueModelShareInviteOutput_ShareScope;
        scopeSummary: SettingsReissueModelShareInviteOutput_ModelShareScopeSummary;
        note: string;
        inviteExpiresAtMs: number;
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
        tokensUsed: number;
        createdAtMs: number;
        updatedAtMs: number;
        redeemedAtMs?: number | null;
        consumerPeerId?: string | null;
        consumerName: string;
        lastSeenAtMs?: number | null;
        revokedAtMs?: number | null;
        connected: boolean;
      };
    };
    remove: {
      mode: 'mutation';
      input: Runtime.RemoveCatalogConnectionInput;
      output: Runtime.CatalogMutationResult;
    };
    removeModelShareSource: {
      mode: 'mutation';
      input: {
        sourceId: string;
      };
      output: {
        removed: boolean;
      };
    };
    resolveModel: {
      mode: 'query';
      input: {
        connectionId: string;
        modelId: string;
        overrides?: SettingsResolveModelInput_ModelOverride;
      };
      output: Runtime.SettingsDefaultModel;
    };
    revokeModelShare: {
      mode: 'mutation';
      input: {
        shareId: string;
      };
      output: {
        revoked: boolean;
      };
    };
    saveCredential: {
      mode: 'mutation';
      input: Runtime.SettingsSaveCredential;
      output: Runtime.SettingsCredentialSaveResult;
    };
    saveUsageCredential: {
      mode: 'mutation';
      input: Runtime.SettingsSaveCredential;
      output: Runtime.CredentialMutationResult;
    };
    setDefault: {
      mode: 'mutation';
      input: Runtime.SetDefaultConnectionTargetInput;
      output: Runtime.CatalogMutationResult;
    };
    storageArchivedSessions: {
      mode: 'query';
      input: {};
      output: {
        items: SettingsStorageArchivedSessionsOutput_SettingsStorageArchivedSessionRef[];
      };
    };
    storageCheckpoints: {
      mode: 'query';
      input: {};
      output: {
        sharedStorage: boolean;
        totalBytes: number;
        orphanBytes: number;
        orphanObjectCount: number;
        orphanSessionCount: number;
        activeOperationCount: number;
        sessions: SettingsStorageCheckpointsOutput_SettingsStorageCheckpointSessionItem[];
      };
    };
    storageCleanup: {
      mode: 'mutation';
      input: {
        action: SettingsStorageCleanupInput_SettingsStorageCleanupAction;
      };
      output: {
        reclaimedBytes: number;
        removedItems: number;
        skippedItems: number;
      };
    };
    storageOverview: {
      mode: 'query';
      input: {
        waitForDbstat?: boolean;
      };
      output: {
        stateRootPath: string;
        totalBytes: number;
        reclaimableSafeBytes: number;
        categories: SettingsStorageOverviewOutput_SettingsStorageCategory[];
        details: SettingsStorageOverviewOutput_SettingsStorageOverviewDetails;
      };
    };
    storageSessions: {
      mode: 'query';
      input: {
        filter?: SettingsStorageSessionsInput_SettingsStorageSessionFilter;
        query?: string;
        offset?: number;
        limit?: number;
      };
      output: {
        totalCount: number;
        filteredCount: number;
        archivedCount: number;
        archivedReclaimableBytes: number;
        items: SettingsStorageSessionsOutput_SettingsStorageSessionItem[];
        hasMore: boolean;
      };
    };
    storageWorktrees: {
      mode: 'query';
      input: {};
      output: {
        totalBytes: number;
        cleanReclaimableBytes: number;
        items: SettingsStorageWorktreesOutput_SettingsStorageWorktreeItem[];
      };
    };
    transcribeDictation: {
      mode: 'query';
      input: {
        connection?: Runtime.ConnectionVersionBasis | null;
        localNative?: boolean;
        audio: string;
        protocol?: Runtime.DictationProtocol | null;
        model?: string | null;
        language?: string | null;
        prompt?: string | null;
      };
      output: string;
    };
    update: {
      mode: 'mutation';
      input: {
        expected: SettingsUpdateInput_ConnectionVersionBasis;
        changes: SettingsUpdateInput_ConnectionCatalogEntryUpdate;
      };
      output: Runtime.CatalogMutationResult;
    };
    updateAssistantPreferences: {
      mode: 'mutation';
      input: Runtime.SettingsPreferencesUpdate;
      output: Runtime.SettingsPreferencesUpdated;
    };
    updateModelSettings: {
      mode: 'mutation';
      input: Runtime.SettingsUpdateModelSettings;
      output: Runtime.CatalogMutationResult;
    };
    updateModelShare: {
      mode: 'mutation';
      input: {
        shareId: string;
        scope?: SettingsUpdateModelShareInput_ShareScope | null;
        note?: string | null;
        /**
         * Present with null clears expiry; omitted leaves expiry unchanged.
         */
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
      };
      output: {
        shareId: string;
        status: SettingsUpdateModelShareOutput_ModelShareStatus;
        scope: SettingsUpdateModelShareOutput_ShareScope;
        scopeSummary: SettingsUpdateModelShareOutput_ModelShareScopeSummary;
        note: string;
        inviteExpiresAtMs: number;
        grantExpiresAtMs?: number | null;
        tokenLimit?: number | null;
        tokensUsed: number;
        createdAtMs: number;
        updatedAtMs: number;
        redeemedAtMs?: number | null;
        consumerPeerId?: string | null;
        consumerName: string;
        lastSeenAtMs?: number | null;
        revokedAtMs?: number | null;
        connected: boolean;
      };
    };
    updateNetwork: {
      mode: 'mutation';
      input: Runtime.SettingsNetworkUpdate;
      output: Runtime.SettingsNetworkUpdated;
    };
    updatePrice: {
      mode: 'mutation';
      input: Runtime.PricingUpdate;
      output: Runtime.SettingsPricingResult;
    };
    usage: {
      mode: 'query';
      input: Runtime.SettingsUsageRead;
      output: {
        through: SettingsUsageOutput_UsageFence;
        /**
         * @maxItems 32
         */
        attempts: SettingsUsageOutput_UsageActivity[];
        total: number;
        nextCursor: SettingsUsageOutput_UsageActivityCursor | null;
      };
    };
    usageSummary: {
      mode: 'query';
      input: Runtime.SettingsUsageSummaryRead;
      output: {
        through: SettingsUsageSummaryOutput_UsageFence;
        summary: SettingsUsageSummaryOutput_SettingsUsageTotals;
        nextCursor: SettingsUsageSummaryOutput_UsageGroupCursor | null;
      };
    };
    voiceAssetInstall: {
      mode: 'mutation';
      input: {
        assetId: string;
      };
      output: {
        assetId: string;
        status: string;
        freedBytes: number;
        message: string | null;
      };
    };
    voiceAssetRemove: {
      mode: 'mutation';
      input: {
        assetId: string;
      };
      output: {
        assetId: string;
        status: string;
        freedBytes: number;
        message: string | null;
      };
    };
    voiceAssetsStatus: {
      mode: 'query';
      input: {
        verify?: boolean;
      };
      output: {
        assetsDir: string | null;
        totalDiskBytes: number;
        installedBytes: number;
        stagingBytes: number;
        ortRuntime: SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeStatus;
        localAsr: SettingsVoiceAssetsStatusOutput_SettingsDictationLocalNativeStatus;
        qwen3Acceleration?: SettingsVoiceAssetsStatusOutput_SettingsQwen3Acceleration | null;
        localLlmAcceleration?: SettingsVoiceAssetsStatusOutput_SettingsQwen3Acceleration | null;
        builtinLocalConnectionId?: string | null;
        assets: SettingsVoiceAssetsStatusOutput_SettingsVoiceAssetItemSummary[];
      };
    };
    watchAssistantPreferences: {
      mode: 'subscription';
      input: {};
      output: {
        predictions: SettingsWatchAssistantPreferencesOutput_MessagePredictionSettings;
        defaultPredictionPrompt: string;
        language: SettingsWatchAssistantPreferencesOutput_LanguagePreference | null;
        resolvedLanguage: SettingsWatchAssistantPreferencesOutput_Language;
        compactionPrompt: string;
        defaultCompactionPrompt: string;
        revision: number;
        displayName: string;
        avatar: SettingsWatchAssistantPreferencesOutput_ProfileAvatar | null;
        bakaAppearance: SettingsWatchAssistantPreferencesOutput_BakaAppearance;
        workspaceInstructions: boolean;
        memory: SettingsWatchAssistantPreferencesOutput_MemoryPolicy;
        defaultSandboxMode: SettingsWatchAssistantPreferencesOutput_Mode;
        shell: SettingsWatchAssistantPreferencesOutput_ShellPolicy;
        gitBashCandidates: string[];
        decisions: SettingsWatchAssistantPreferencesOutput_DecisionPolicy;
        promptTemplates: SettingsWatchAssistantPreferencesOutput_PromptTemplate[];
        imageGeneration: SettingsWatchAssistantPreferencesOutput_ImageGenerationPolicy;
        imageGenerationChoices: SettingsWatchAssistantPreferencesOutput_SettingsImageGenerationChoice[];
        imageGenerationResolved: SettingsWatchAssistantPreferencesOutput_SettingsImageGenerationChoice | null;
        storageLifecycle: SettingsWatchAssistantPreferencesOutput_StorageLifecyclePolicy;
        remoteModelSharing: SettingsWatchAssistantPreferencesOutput_RemoteModelSharingPolicy;
        dictation: SettingsWatchAssistantPreferencesOutput_DictationPolicy;
        bakaChoiceAutoExpire: SettingsWatchAssistantPreferencesOutput_BakaChoiceAutoExpire;
      };
    };
    watchModelShares: {
      mode: 'subscription';
      input: {};
      output: {
        shares: SettingsWatchModelSharesOutput_ModelShareSummary[];
        sources: SettingsWatchModelSharesOutput_ModelShareSourceSummary[];
      };
    };
  };
  channelRuntime: {
    channelCredentialRead: {
      mode: 'query';
      input: {
        id: string;
        generation: number;
      };
      output:
        | {
            kind: 'found';
            secret?: string | null;
            generation: number;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelCredentialWrite: {
      mode: 'mutation';
      input: {
        id: string;
        generation: number;
        clear?: boolean;
      };
      output:
        | {
            kind: 'applied';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelFeedbackAck: {
      mode: 'mutation';
      input: {
        id: string;
        generation: number;
        throughSequence: number;
      };
      output:
        | {
            kind: 'applied';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelInboundSubmit: {
      mode: 'mutation';
      input: {
        id: string;
        generation: number;
        conversationId: string;
        senderId: string;
        externalMessageId: string;
        text?: string;
        attachments?: ChannelRuntimeChannelInboundSubmitInput_ChannelAttachmentRef[];
        replyTarget: unknown;
      };
      output:
        | {
            outcome: 'accepted';
            sequence: number;
            feedbackStage: ChannelRuntimeChannelInboundSubmitOutput_ChannelFeedbackStage;
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'duplicate';
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'pairing_required';
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'denied';
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'backpressure';
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'revoked';
            [k: string]: unknown | undefined;
          }
        | {
            outcome: 'stale_generation';
            [k: string]: unknown | undefined;
          };
    };
    channelMediaGet: {
      mode: 'query';
      input: {
        id: string;
        generation: number;
        mediaId: string;
      };
      output:
        | {
            kind: 'ready';
            attachment: ChannelRuntimeChannelMediaGetOutput_ChannelAttachmentRef;
            dataBase64: string;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'not_found';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelMediaPut: {
      mode: 'query';
      input: {
        id: string;
        generation: number;
        name: string;
        mimeType: string;
        dataBase64: string;
      };
      output:
        | {
            kind: 'stored';
            attachment: ChannelRuntimeChannelMediaPutOutput_ChannelAttachmentRef;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelOutboxAck: {
      mode: 'mutation';
      input: {
        id: string;
        generation: number;
        outboxId: number;
        outcome: ChannelRuntimeChannelOutboxAckInput_ChannelOutboxAckOutcome;
        error?: string | null;
        nextReplyTarget?: {
          [k: string]: unknown | undefined;
        };
      };
      output:
        | {
            kind: 'updated';
            status: string;
            attempts: number;
            nextAttemptAt?: number | null;
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'not_found';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelOutboxPull: {
      mode: 'query';
      input: {
        id: string;
        generation: number;
        limit?: number | null;
      };
      output:
        | {
            kind: 'ready';
            items: ChannelRuntimeChannelOutboxPullOutput_ChannelOutboxItem[];
            feedback: ChannelRuntimeChannelOutboxPullOutput_ChannelFeedbackSnapshot[];
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelStatusReport: {
      mode: 'mutation';
      input: {
        id: string;
        generation: number;
        status: string;
        detail?: string | null;
      };
      output:
        | {
            kind: 'applied';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'stale_generation';
            [k: string]: unknown | undefined;
          }
        | {
            kind: 'revoked';
            [k: string]: unknown | undefined;
          };
    };
    channelWorkerAccounts: {
      mode: 'query';
      input: {
        channelKind?: string | null;
      };
      output: {
        accounts: ChannelRuntimeChannelWorkerAccountsOutput_ChannelWorkerAccount[];
      };
    };
  };
  settingsAuthentication: {
    loginCredential: {
      mode: 'mutation';
      input: Runtime.SettingsCredentialLogin;
      output: Runtime.SettingsCredentialLoginResult;
    };
    provider: {
      mode: 'query';
      input: Runtime.Identity;
      output: {
        identity: SettingsAuthenticationProviderOutput_Identity;
        descriptor: SettingsAuthenticationProviderOutput_Descriptor;
      };
    };
  };
  settingsSetup: {
    discoverModels: {
      mode: 'mutation';
      input: Runtime.ConnectionCredentialTarget;
      output:
        | {
            kind: 'ready';
            connection: Runtime.ConnectionVersionBasis;
          }
        | {
            kind: 'empty';
          }
        | {
            kind: 'failed';
          }
        | {
            kind: 'superseded';
          };
    };
  };
  deploymentManager: {
    bindingCandidates: {
      mode: 'query';
      input: Runtime.BindingCandidatesRead;
      output: Runtime.BindingCandidatesPage;
    };
    configure: {
      mode: 'mutation';
      input: Runtime.InstanceConfigure;
      output: Runtime.ManagementResultForDeploymentRef;
    };
    configureBatch: {
      mode: 'mutation';
      input: Runtime.InstanceConfigureBatch;
      output: Runtime.ManagementResultForDeploymentRef;
    };
    editComposition: {
      mode: 'mutation';
      input: Runtime.CompositionEdit;
      output: Runtime.ManagementResultForDeploymentRef;
    };
    exportPackage: {
      mode: 'subscription';
      /**
       * An immutable package from one committed revision, including binary files.
       */
      input: {
        source: Runtime.DeploymentRef;
        package: Runtime.PackageRef;
      };
      /**
       * Bundle JSON already encodes file bytes; text chunks add no second base64 layer.
       */
      output:
        | {
            kind: 'chunk';
            offset: number;
            totalBytes: number;
            text: string;
          }
        | {
            kind: 'complete';
          };
    };
    install: {
      mode: 'mutation';
      input: Runtime.PackageInstall;
      output: Runtime.ManagementResultForPackageInstalled;
    };
    installSource: {
      mode: 'mutation';
      input: {
        expectedRevision: number;
        /**
         * UTF-8 package files, including maka.extension.json. Bytes determine identity.
         */
        files: {
          [k: string]: string | undefined;
        };
      };
      output: Runtime.ManagementResultForPackageInstalled;
    };
    installUrl: {
      mode: 'mutation';
      input: {
        expectedRevision: number;
        url: string;
        /**
         * Optional SHA-256 of the downloaded bundle bytes, from a trusted publisher.
         */
        sha256?: string | null;
      };
      output: Runtime.ManagementResultForPackageInstalled;
    };
    instances: {
      mode: 'query';
      input: Runtime.DeploymentInstances;
      output: Runtime.ManagedInstancesPage;
    };
    packageSettings: {
      mode: 'query';
      input: Runtime.PackageSettingsRead;
      output: Runtime.PackageSettingsPage;
    };
    read: {
      mode: 'query';
      input: Runtime.DeploymentRead;
      output: Runtime.ManagedDeployment;
    };
    readDocument: {
      mode: 'query';
      input: Runtime.DeploymentDocumentRead;
      output: Runtime.DeploymentDocumentChunk;
    };
    readPackage: {
      mode: 'query';
      input: {
        source: Runtime.DeploymentRef;
        package: Runtime.PackageRef;
        path?: string | null;
        offset: number;
      };
      output: {
        paths: string[];
        text?: string | null;
        next?: number | null;
      };
    };
    readSettings: {
      mode: 'query';
      input: Runtime.InstanceSettingsRead;
      output: Runtime.InstanceSettingsPage;
    };
    readUi: {
      mode: 'query';
      input: Runtime.UiRead;
      output: Runtime.UiCatalog;
    };
    replace: {
      mode: 'mutation';
      input: Runtime.DeploymentReplace;
      output: Runtime.ManagementResultForDeploymentRef;
    };
    replaceSource: {
      mode: 'mutation';
      input: {
        expectedRevision: number;
        document: Runtime.DeploymentDocument;
      };
      output: Runtime.ManagementResultForDeploymentRef;
    };
    roomSpaces: {
      mode: 'query';
      input: {};
      output: {
        source: DeploymentManagerRoomSpacesOutput_DeploymentRef;
        packages: DeploymentManagerRoomSpacesOutput_InstalledRoomSpacePackage[];
      };
    };
    setEnabled: {
      mode: 'mutation';
      input: Runtime.InstanceSetEnabled;
      output: Runtime.ManagementResultForDeploymentRef;
    };
    watch: {
      mode: 'subscription';
      input: Runtime.UiWatch;
      output: Runtime.DeploymentRef;
    };
  };
  terminal: {
    acquire: {
      mode: 'subscription';
      input: Runtime.TerminalTarget;
      output: Runtime.TerminalOutcome_TerminalLeaseUpdate;
    };
    control: {
      mode: 'query';
      input: Runtime.TerminalControl;
      output: Runtime.TerminalOutcome_TerminalControlReceipt;
    };
    list: {
      mode: 'query';
      input: Runtime.TerminalList;
      output: Runtime.TerminalOutcome_TerminalPage;
    };
    read: {
      mode: 'query';
      input: Runtime.TerminalTarget;
      output: Runtime.TerminalOutcome_ResourceUpdate;
    };
    readDisplay: {
      mode: 'subscription';
      input: Runtime.TerminalTarget;
      output:
        | {
            kind: 'completed';
            value: TerminalReadDisplayOutput_TerminalDisplayPart;
          }
        | {
            kind: 'failed';
            message: string;
          };
    };
    readOutput: {
      mode: 'query';
      input: Runtime.TerminalOutputRequest;
      output: Runtime.TerminalOutcome_TerminalOutputEvent;
    };
    release: {
      mode: 'mutation';
      input: Runtime.TerminalController;
      output: Runtime.TerminalOutcome_TerminalReleased;
    };
    start: {
      mode: 'mutation';
      input: Runtime.TerminalStart;
      output: Runtime.TerminalOutcome_ResourceUpdate;
    };
    stop: {
      mode: 'mutation';
      input: Runtime.TerminalTarget;
      output: Runtime.TerminalOutcome_TerminalStopped;
    };
    watch: {
      mode: 'subscription';
      input: Runtime.TerminalTarget;
      output: Runtime.TerminalOutcome_ResourceUpdate;
    };
    watchList: {
      mode: 'subscription';
      input: Runtime.TerminalList;
      output: Runtime.TerminalOutcome_TerminalPage;
    };
    watchOutput: {
      mode: 'subscription';
      input: Runtime.TerminalOutputRequest;
      output: Runtime.TerminalOutcome_TerminalOutputEvent;
    };
  };
  skillLibrary: {
    candidates: {
      mode: 'query';
      input: {
        directory: SkillLibraryCandidatesInput_SkillLibraryCandidateDirectory | null;
        tools: string[];
        query: string;
      };
      output: Runtime.SkillModelSearchResult;
    };
    delete: {
      mode: 'mutation';
      input: Runtime.SkillLibraryManageSkill;
      output: Runtime.SkillLibraryChangeResult;
    };
    discoverSource: {
      mode: 'query';
      input: Runtime.SkillLibraryDiscoverSource;
      output: Runtime.SkillLibraryDiscoveredSource;
    };
    install: {
      mode: 'mutation';
      input: Runtime.SkillLibraryInstall;
      output: Runtime.SkillLibraryInstallResult;
    };
    list: {
      mode: 'query';
      input: Runtime.SkillLibraryList;
      output: Runtime.SkillLibraryPage;
    };
    load: {
      mode: 'query';
      /**
       * Actual Agent registrations are supplied outside model-controlled arguments.
       * These names describe compatibility and confer no execution authority.
       */
      input: {
        workspace?: Runtime.AgentWorkspace | null;
        tools: string[];
        input: Runtime.SkillModelLoad;
      };
      output: Runtime.SkillModelLoadResult;
    };
    prepare: {
      mode: 'query';
      /**
       * Actual Agent registrations are supplied outside model-controlled arguments.
       * These names describe compatibility and confer no execution authority.
       */
      input: {
        workspace?: Runtime.AgentWorkspace | null;
        tools: string[];
        input: Runtime.SkillPrepare;
      };
      output: Runtime.SkillPreparation;
    };
    read: {
      mode: 'query';
      input: Runtime.SkillLibraryRead;
      output: Runtime.SkillLibraryDocument;
    };
    search: {
      mode: 'query';
      /**
       * Actual Agent registrations are supplied outside model-controlled arguments.
       * These names describe compatibility and confer no execution authority.
       */
      input: {
        workspace?: Runtime.AgentWorkspace | null;
        tools: string[];
        input: Runtime.SkillModelSearch;
      };
      output: Runtime.SkillModelSearchResult;
    };
    setPreference: {
      mode: 'mutation';
      input: Runtime.SkillLibrarySetPreference;
      output: Runtime.SkillLibraryPreferenceResult;
    };
    update: {
      mode: 'mutation';
      input: Runtime.SkillLibraryManageSkill;
      output: Runtime.SkillLibraryChangeResult;
    };
  };
  notes: {
    abortAssetUpload: {
      mode: 'mutation';
      input: {
        uploadId: string;
      };
      output: {
        aborted: boolean;
      };
    };
    appendAssetChunk: {
      mode: 'mutation';
      input: {
        uploadId: string;
        offset: number;
        /**
         * Optional base64 payload for JS/Web callers; native clients attach raw bytes in the `chunk` resource.
         */
        dataBase64?: string | null;
      };
      output: {
        uploadId: string;
        receivedBytes: number;
      };
    };
    applyPatch: {
      mode: 'mutation';
      input: {
        patch?: string | null;
        moves?: NotesApplyPatchInput_NoteMoveOp[];
        expectedRevisions?: {
          [k: string]: string | undefined;
        };
      };
      output:
        | {
            kind: 'applied';
            changes: NotesApplyPatchOutput_NotesApplyPatchChange[];
          }
        | {
            kind: 'conflict';
            id: string;
            expectedRevision: string;
            current: NotesApplyPatchOutput_NoteDocument;
          }
        | {
            kind: 'not_found';
            id: string;
          };
    };
    backlinks: {
      mode: 'query';
      input: {
        id: string;
      };
      output: {
        targetId: string;
        backlinks: NotesBacklinksOutput_NoteBacklink[];
      };
    };
    beginAssetUpload: {
      mode: 'mutation';
      input: {
        mimeType: string;
        filename?: string | null;
      };
      output: {
        uploadId: string;
        maxChunkBytes: number;
      };
    };
    create: {
      mode: 'mutation';
      input: {
        id?: string | null;
        title?: string | null;
        content?: string | null;
      };
      output: {
        note: NotesCreateOutput_NoteDocument;
      };
    };
    createFolder: {
      mode: 'mutation';
      input: {
        path: string;
      };
      output: {
        path: string;
      };
    };
    delete: {
      mode: 'mutation';
      input: {
        id: string;
      };
      output: {
        deleted: boolean;
      };
    };
    deleteAssets: {
      mode: 'mutation';
      input: {
        ids?: string[];
        unreferencedOnly?: boolean;
      };
      output: {
        deletedIds: string[];
        reclaimedBytes: number;
      };
    };
    deleteFolder: {
      mode: 'mutation';
      input: {
        path: string;
        recursive?: boolean;
      };
      output: {
        deleted: boolean;
      };
    };
    edit: {
      mode: 'mutation';
      input: {
        id: string;
        content: string;
        expectedRevision?: string | null;
      };
      output:
        | {
            kind: 'updated';
            note: NotesEditOutput_NoteDocument;
          }
        | {
            kind: 'conflict';
            current: NotesEditOutput_NoteDocument;
          }
        | {
            kind: 'not_found';
          };
    };
    finishAssetUpload: {
      mode: 'mutation';
      input: {
        uploadId: string;
      };
      output: {
        id: string;
        uri: string;
        mimeType: string;
        byteLength: number;
        playbackUrl?: string | null;
      };
    };
    importAsset: {
      mode: 'mutation';
      input: {
        /**
         * Local file path or file:// URI dropped by the user into a note.
         */
        path: string;
      };
      output: {
        id: string;
        uri: string;
        mimeType: string;
        byteLength: number;
        playbackUrl?: string | null;
      };
    };
    list: {
      mode: 'query';
      input: {
        query?: string | null;
      };
      output: {
        notes: NotesListOutput_NoteSummary[];
        folders?: string[];
        rootId?: string | null;
      };
    };
    listAssets: {
      mode: 'query';
      input: {};
      output: {
        assets: NotesListAssetsOutput_NotesAssetInfo[];
        totalBytes: number;
        unreferencedBytes: number;
        unreferencedCount: number;
      };
    };
    moveFolder: {
      mode: 'mutation';
      input: {
        path: string;
        targetPath: string;
      };
      output: {
        path: string;
        movedNotes: NotesMoveFolderOutput_NotesMovedNoteRef[];
      };
    };
    moveNote: {
      mode: 'mutation';
      input: {
        id: string;
        targetId: string;
        title?: string | null;
      };
      output: {
        note: NotesMoveNoteOutput_NoteDocument;
      };
    };
    patch: {
      mode: 'mutation';
      input: {
        id: string;
        oldString: string;
        newString: string;
        replaceAll?: boolean;
        expectedRevision?: string | null;
      };
      output:
        | {
            kind: 'updated';
            note: NotesPatchOutput_NoteDocument;
          }
        | {
            kind: 'conflict';
            current: NotesPatchOutput_NoteDocument;
          }
        | {
            kind: 'not_found';
          };
    };
    read: {
      mode: 'query';
      input: {
        id: string;
        mode?: NotesReadInput_NotesReadMode;
        heading?: string | null;
        startLine?: number | null;
        endLine?: number | null;
      };
      output: {
        note?: NotesReadOutput_NoteDocument | null;
        outline?: NotesReadOutput_NoteOutlineHeading[] | null;
        totalLines?: number | null;
        startLine?: number | null;
        endLine?: number | null;
      };
    };
    readAsset: {
      mode: 'query';
      input: {
        id: string;
      };
      output: {
        asset?: NotesReadAssetOutput_NoteAsset | null;
      };
    };
    readAssetChunk: {
      mode: 'query';
      input: {
        id: string;
        offset: number;
        length?: number | null;
      };
      output: {
        id: string;
        mimeType: string;
        totalBytes: number;
        offset: number;
        dataBase64: string;
        eof: boolean;
      };
    };
    resolveAsset: {
      mode: 'query';
      input: {
        id: string;
      };
      output: {
        asset?: NotesResolveAssetOutput_NotesResolvedAsset | null;
      };
    };
    resolveLink: {
      mode: 'query';
      input: {
        target: string;
        syntax?: NotesResolveLinkInput_NoteLinkSyntax;
      };
      output:
        | {
            kind: 'resolved';
            note: NotesResolveLinkOutput_NoteSummary;
            matchedBy: NotesResolveLinkOutput_NoteLinkMatchKind;
          }
        | {
            kind: 'ambiguous';
            normalizedTarget: string;
            candidates: NotesResolveLinkOutput_NoteSummary[];
            matchedBy: NotesResolveLinkOutput_NoteLinkMatchKind;
          }
        | {
            kind: 'missing';
            normalizedTarget: string;
          };
    };
    search: {
      mode: 'query';
      input: {
        query?: string | null;
        folder?: string | null;
        tag?: string | null;
        status?: string | null;
        limit?: number | null;
        offset?: number | null;
        excludeInactive?: boolean;
        pinnedFirst?: boolean;
      };
      output: {
        notes: NotesSearchOutput_NoteSearchHit[];
        folders?: string[];
        totalMatches: number;
        truncated: boolean;
      };
    };
    storeAsset: {
      mode: 'mutation';
      input: {
        mimeType: string;
        dataBase64: string;
        filename?: string | null;
      };
      output: {
        id: string;
        uri: string;
        mimeType: string;
        byteLength: number;
        playbackUrl?: string | null;
      };
    };
    watch: {
      mode: 'subscription';
      input: {};
      output:
        | {
            kind: 'changed';
            id: string;
            revision: string;
          }
        | {
            kind: 'deleted';
            id: string;
          }
        | {
            kind: 'moved';
            fromId: string;
            toId: string;
            revision: string;
          }
        | {
            kind: 'folder_deleted';
            path: string;
            deletedIds: string[];
          }
        | {
            kind: 'folder_moved';
            fromPath: string;
            toPath: string;
            movedNotes: NotesWatchOutput_NotesMovedNoteRef[];
          };
    };
    write: {
      mode: 'mutation';
      input: {
        action?: NotesWriteInput_NotesWriteAction;
        id?: string | null;
        title?: string | null;
        content?: string | null;
        oldString?: string | null;
        newString?: string | null;
        replaceAll?: boolean;
        targetId?: string | null;
        expectedRevision?: string | null;
      };
      output:
        | {
            kind: 'created';
            note: NotesWriteOutput_NoteDocument;
          }
        | {
            kind: 'updated';
            note: NotesWriteOutput_NoteDocument;
          }
        | {
            kind: 'patched';
            note: NotesWriteOutput_NoteDocument;
          }
        | {
            kind: 'moved';
            note: NotesWriteOutput_NoteDocument;
          }
        | {
            kind: 'conflict';
            current: NotesWriteOutput_NoteDocument;
          }
        | {
            kind: 'not_found';
          };
    };
  };
  workspaceComputer: {
    browser: {
      mode: 'mutation';
      input: Runtime.BrowserRequest;
      output: Runtime.ComputerReply;
    };
    desktop: {
      mode: 'mutation';
      input: Runtime.DesktopRequest;
      output: Runtime.ComputerReply;
    };
    presentTarget: {
      mode: 'mutation';
      input: Runtime.ComputerPresentTarget;
      output: Runtime.ComputerPresentationResult;
    };
    readFrame: {
      mode: 'query';
      input: Runtime.ComputerReadFrame;
      output: Runtime.ComputerFrameResult;
    };
    watchFrames: {
      mode: 'subscription';
      input: Runtime.ComputerWatchFrames;
      output: Runtime.ComputerFrameNotice;
    };
    watchStage: {
      mode: 'subscription';
      input: Runtime.ComputerWatchStage;
      output: Runtime.ComputerStageSnapshot;
    };
  };
  workspaceWeb: {
    capture: {
      mode: 'query';
      input: {};
      output: Runtime.WebCapture;
    };
    checkKey: {
      mode: 'mutation';
      input: Runtime.WebKey;
      output: Runtime.WebUpdate;
    };
    deleteKey: {
      mode: 'mutation';
      input: Runtime.WebKey;
      output: Runtime.WebUpdate;
    };
    fetch: {
      mode: 'mutation';
      input: Runtime.WebCall_WebFetch;
      output: Runtime.WebResult;
    };
    probe: {
      mode: 'mutation';
      input: Runtime.WebProbe;
      output: Runtime.WebResult;
    };
    save: {
      mode: 'mutation';
      input: Runtime.WebSet;
      output: Runtime.WebUpdate;
    };
    saveKey: {
      mode: 'mutation';
      input: Runtime.WebKey;
      output: Runtime.WebUpdate;
    };
    search: {
      mode: 'mutation';
      input: Runtime.WebCall_WebQuery;
      output: Runtime.WebResult;
    };
    snapshot: {
      mode: 'query';
      input: {};
      output: Runtime.WebSnapshot;
    };
  };
  workspaceDecisionsApi: {
    credential: {
      mode: 'mutation';
      input: Runtime.DecisionsApiCredential;
      output: Runtime.DecisionsApiUpdate;
    };
    evaluate: {
      mode: 'mutation';
      input: Runtime.DecisionsEvaluation;
      output: Runtime.DecisionsApiResult;
    };
    save: {
      mode: 'mutation';
      input: Runtime.DecisionsApiSet;
      output: Runtime.DecisionsApiUpdate;
    };
    snapshot: {
      mode: 'query';
      input: {};
      output: Runtime.DecisionsSnapshot;
    };
    status: {
      mode: 'query';
      input: {};
      output: Runtime.DecisionsApiStatus;
    };
  };
}
export interface AgentAgentRoleInput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentAgentRoleInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentAgentRoleInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentAgentRoleInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentAgentRoleInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentAgentRoleOutput_RoleSummary {
  hostCapabilityCeiling?: AgentAgentRoleOutput_HostCapabilities | null;
  slug: AgentAgentRoleOutput_RoleSlug;
  location: AgentAgentRoleOutput_RoleLocation;
  scope: AgentAgentRoleOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentAgentRoleOutput_RoleBackend | null;
  backendDisplay?: AgentAgentRoleOutput_RoleBackendDisplay | null;
  permissions: AgentAgentRoleOutput_RolePermissions;
  workspace: AgentAgentRoleOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentAgentRoleOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentAgentRoleOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentAgentRoleOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentAgentRoleOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentAgentRoleOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentAgentRoleOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentAgentRoleOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentAgentRoleOutput_AgentBackendPreference | null;
}
export interface AgentAgentRoleOutput_RoleDetail {
  summary: AgentAgentRoleOutput_RoleSummary;
  instruction: string;
  digest: string;
}
export interface AgentAttachmentDescriptorOutput_AgentAttachmentDescriptor {
  name: string;
  mimeType?: string | null;
  bytes: number;
  isImage: boolean;
}
export interface AgentBakaOutboxOutput_CallSummary {
  callId: AgentBakaOutboxOutput_RunId;
  startedAt: number;
  endedAt?: number | null;
  count: number;
  [k: string]: unknown | undefined;
}
export interface AgentBakaOutboxOutput_CallUtterance {
  callId: AgentBakaOutboxOutput_RunId;
  sequence: number;
  occurredAt: number;
  speaker: AgentBakaOutboxOutput_CallSpeaker;
  text: string;
  interrupted: boolean;
  outboxRef?: number | null;
}
/**
 * Most recent discovery association added after a Baka message was published.
 */
export interface AgentBakaOutboxOutput_AgentBakaDiscoveryLink {
  revision: number;
  messageId: string;
  turnId?: string | null;
  discovery: AgentBakaOutboxOutput_AgentDiscoveryPublication;
}
export interface AgentBakaOutboxOutput_AgentDiscoveryPublication {
  recordId: string;
  workerSessionId: string;
  workerTurnId: string;
}
/**
 * Most recent inline choice resolution written in place without advancing the unread cursor.
 */
export interface AgentBakaOutboxOutput_AgentBakaChoiceResolutionUpdate {
  revision: number;
  sequence: number;
  turnId?: string | null;
  choiceId: string;
  resolution: AgentBakaOutboxOutput_AgentBakaChoiceResolution;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentBakaOutboxOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentBakaOutboxOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentBakaOutboxOutput_AgentBakaChoiceDismissActor | null;
}
/**
 * Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
 */
export interface AgentBakaOutboxOutput_AgentBakaOpenChoice {
  sequence: number;
  turnId?: string | null;
  at: number;
  choices: AgentBakaOutboxOutput_AgentBakaChoicePrompt;
}
/**
 * Non-blocking structured decision prompt attached to a Baka outbox message.
 */
export interface AgentBakaOutboxOutput_AgentBakaChoicePrompt {
  id: string;
  prompt: string;
  mode: AgentBakaOutboxOutput_AgentBakaChoiceMode;
  options: AgentBakaOutboxOutput_AgentBakaChoiceOption[];
  allowOther?: boolean;
  resolution?: AgentBakaOutboxOutput_AgentBakaChoiceResolution | null;
}
/**
 * One selectable option inside a `BakaChoicePrompt`.
 */
export interface AgentBakaOutboxOutput_AgentBakaChoiceOption {
  id: string;
  label: string;
  description?: string | null;
}
export interface AgentBakaOutboxOutput_AgentBakaMessage {
  /**
   * Identifies the worker run when the Host posted its answer directly.
   */
  workerResult?: AgentBakaOutboxOutput_AgentBakaWorkerResult | null;
  /**
   * Original investigation behind this publication, independent of later Baka Turns.
   */
  discovery?: AgentBakaOutboxOutput_AgentDiscoveryPublication | null;
  /**
   * Monotonic position in the outbox, starting at 1.
   */
  sequence: number;
  /**
   * Idempotency key chosen by SendUser or assigned by the Host for a worker result.
   */
  messageId: string;
  /**
   * Position within the publication. A worker result always has index zero.
   */
  index: number;
  text: string;
  /**
   * Optional attachments delivered alongside or instead of text.
   */
  attachments?: AgentBakaOutboxOutput_AgentBakaAttachment[];
  /**
   * Optional non-blocking inline choice card attached to this message.
   */
  choices?: AgentBakaOutboxOutput_AgentBakaChoicePrompt | null;
  handoff?: AgentBakaOutboxOutput_AgentBakaHandoff | null;
  /**
   * Milliseconds since the Unix epoch when the message was recorded.
   */
  at: number;
  /**
   * Originating Baka Turn, including for a worker result delivered during a later Turn.
   */
  turnId?: string | null;
  /**
   * Optional user message ID in this Baka session that this message explicitly replies to.
   * Host-validated at publish time; omitted for ordinary adjacent Q&A.
   */
  replyToMessageId?: string | null;
}
export interface AgentBakaOutboxOutput_AgentBakaWorkerResult {
  rootId: string;
  sessionId: string;
  runId: AgentBakaOutboxOutput_RunId;
  title: string;
  dispatchId: string;
  row: AgentBakaOutboxOutput_HistoryRowAddress;
  through: number;
}
/**
 * One attachment delivered by the Baka inside a `SendUser` message.
 * Always owned by the Baka Session itself (zero-byte projected via `CopyArtifact`).
 */
export interface AgentBakaOutboxOutput_AgentBakaAttachment {
  id: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentBakaOutboxOutput_AttachmentKind;
}
export interface AgentBakaOutboxOutput_AgentBakaHandoff {
  rootId?: string | null;
  sessionId: string;
  title?: string | null;
  summary?: string | null;
}
export interface AgentBakaWorkItemsOutput_AgentWorkItem {
  id: string;
  title: string;
  mode: AgentBakaWorkItemsOutput_AgentWorkMode;
  bucket: AgentBakaWorkItemsOutput_AgentWorkBucket;
  statusOverride?: AgentBakaWorkItemsOutput_AgentWorkItemOverride | null;
  members: AgentBakaWorkItemsOutput_AgentWorkMember[];
  openChoices: AgentBakaWorkItemsOutput_AgentBakaOpenChoice[];
  mutedNeedsYou: boolean;
  updatedAt: number;
}
export interface AgentBakaWorkItemsOutput_AgentWorkMember {
  rootId: string;
  sessionId: string;
  title: string;
  adopted: boolean;
  archived: boolean;
  working: boolean;
  waiting: boolean;
  failed: boolean;
  preview?: string | null;
  updatedAt: number;
}
/**
 * Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
 */
export interface AgentBakaWorkItemsOutput_AgentBakaOpenChoice {
  sequence: number;
  turnId?: string | null;
  at: number;
  choices: AgentBakaWorkItemsOutput_AgentBakaChoicePrompt;
}
/**
 * Non-blocking structured decision prompt attached to a Baka outbox message.
 */
export interface AgentBakaWorkItemsOutput_AgentBakaChoicePrompt {
  id: string;
  prompt: string;
  mode: AgentBakaWorkItemsOutput_AgentBakaChoiceMode;
  options: AgentBakaWorkItemsOutput_AgentBakaChoiceOption[];
  allowOther?: boolean;
  resolution?: AgentBakaWorkItemsOutput_AgentBakaChoiceResolution | null;
}
/**
 * One selectable option inside a `BakaChoicePrompt`.
 */
export interface AgentBakaWorkItemsOutput_AgentBakaChoiceOption {
  id: string;
  label: string;
  description?: string | null;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentBakaWorkItemsOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentBakaWorkItemsOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentBakaWorkItemsOutput_AgentBakaChoiceDismissActor | null;
}
export interface AgentChangeMemoryOutput_MemoryRecord {
  id: string;
  content: string;
  pinned: boolean;
  source: AgentChangeMemoryOutput_MemorySource;
  sourceSessionId?: string | null;
  sourceMessageId?: string | null;
  expiresAt?: number | null;
  createdAt: number;
  updatedAt: number;
}
export interface AgentChangeSessionGroupOutput_AgentSessionGroup {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
}
export interface AgentCheckpointReceiptInput_RecoveryRef {
  source: AgentCheckpointReceiptInput_DeploymentRef;
  namespace: AgentCheckpointReceiptInput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentCheckpointReceiptInput_RecoveryContract;
  recovery: AgentCheckpointReceiptInput_RecoveryProtocol;
}
export interface AgentCheckpointReceiptInput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentCheckpointReceiptInput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentCheckpointReceiptInput_Transport;
  digest: string;
}
export interface AgentCheckpointReceiptInput_AgentCheckpointPublish {
  sessionId: string;
  expectedRevision: string | null;
  /**
   * Membership confirmation returned by previewHistoryCheckpoint, not a live revision.
   */
  confirmedSubtreeDigest: string;
  /**
   * Null captures history only. Otherwise the caller explicitly selects the
   * Workspace consistency guarantee; other applications are never fenced.
   */
  workspaceConsistency: AgentCheckpointReceiptInput_AgentCheckpointWorkspaceConsistency | null;
  /**
   * Explicitly include repository history and staged content in the workspace.
   */
  includeGit?: boolean;
}
export interface AgentCheckpointReceiptOutput_OperationObservation {
  reference: AgentCheckpointReceiptOutput_RecoveryRef;
  outcome: AgentCheckpointReceiptOutput_OperationOutcome;
  cleanup: AgentCheckpointReceiptOutput_OperationCleanup;
}
export interface AgentCheckpointReceiptOutput_RecoveryRef {
  source: AgentCheckpointReceiptOutput_DeploymentRef;
  namespace: AgentCheckpointReceiptOutput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentCheckpointReceiptOutput_RecoveryContract;
  recovery: AgentCheckpointReceiptOutput_RecoveryProtocol;
}
export interface AgentCheckpointReceiptOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentCheckpointReceiptOutput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentCheckpointReceiptOutput_Transport;
  digest: string;
}
export interface AgentCheckpointReceiptOutput_AgentCheckpointPublication {
  state: AgentCheckpointReceiptOutput_AgentHistoryCheckpointState;
  /**
   * Source-certified eligibility of this exact snapshot, not execution authority.
   */
  continuation: AgentCheckpointReceiptOutput_AgentCheckpointContinuation;
  /**
   * Cleanup failure does not undo a successful publication.
   */
  cleanupPending: boolean;
  workspace?: AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceNotice | null;
}
export interface AgentCheckpointReceiptOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentCheckpointReceiptOutput_AgentHistoryCheckpointObject;
}
export interface AgentCheckpointReceiptOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceNotice {
  consistency: AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentCheckpointReceiptOutput_AgentCheckpointWorkspaceWarning;
}
export interface AgentCodeDefinitionInput_WorkspacePath {
  bytesBase64: string;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeDefinitionInput_AgentCodePosition {
  line: number;
  column: number;
}
export interface AgentCodeDefinitionOutput_AgentCodeRange {
  start: AgentCodeDefinitionOutput_AgentCodePosition;
  end: AgentCodeDefinitionOutput_AgentCodePosition;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeDefinitionOutput_AgentCodePosition {
  line: number;
  column: number;
}
export interface AgentCodeDefinitionOutput_AgentCodeLocation {
  path: AgentCodeDefinitionOutput_WorkspacePath;
  range: AgentCodeDefinitionOutput_AgentCodeRange;
  preview: string;
}
export interface AgentCodeDefinitionOutput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentCodeHoverInput_WorkspacePath {
  bytesBase64: string;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeHoverInput_AgentCodePosition {
  line: number;
  column: number;
}
export interface AgentCodeHoverOutput_AgentCodeHoverResult {
  backend: AgentCodeHoverOutput_AgentCodeBackend;
  symbol: string;
  range: AgentCodeHoverOutput_AgentCodeRange | null;
  markdown: string;
}
export interface AgentCodeHoverOutput_AgentCodeRange {
  start: AgentCodeHoverOutput_AgentCodePosition;
  end: AgentCodeHoverOutput_AgentCodePosition;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeHoverOutput_AgentCodePosition {
  line: number;
  column: number;
}
export interface AgentCodeReferencesInput_WorkspacePath {
  bytesBase64: string;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeReferencesInput_AgentCodePosition {
  line: number;
  column: number;
}
export interface AgentCodeReferencesOutput_AgentCodeLocation {
  path: AgentCodeReferencesOutput_WorkspacePath;
  range: AgentCodeReferencesOutput_AgentCodeRange;
  preview: string;
}
export interface AgentCodeReferencesOutput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentCodeReferencesOutput_AgentCodeRange {
  start: AgentCodeReferencesOutput_AgentCodePosition;
  end: AgentCodeReferencesOutput_AgentCodePosition;
}
/**
 * Zero-based line and UTF-16 code-unit column, matching LSP and NSH Editor positions.
 */
export interface AgentCodeReferencesOutput_AgentCodePosition {
  line: number;
  column: number;
}
/**
 * Stable logical Run receipt, independent of activations and the current Session tip.
 */
export interface AgentCompactOutput_AgentExecution {
  sessionId: string;
  turnId: string;
  runId: AgentCompactOutput_RunId;
  /**
   * Run-local event count, not the root-global transcript cursor.
   */
  highWater: number;
  state: AgentCompactOutput_AgentExecutionState;
}
export interface AgentCompactOutput_ToolKey {
  attempt: AgentCompactOutput_ModelAttemptId;
  call: string;
}
export interface AgentCompactOutput_ExternalPublicationKey {
  publication: AgentCompactOutput_ExternalPublicationId;
  index: number;
}
export interface AgentCompactOutput_RecoveryRef {
  source: AgentCompactOutput_DeploymentRef;
  namespace: AgentCompactOutput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentCompactOutput_RecoveryContract;
  recovery: AgentCompactOutput_RecoveryProtocol;
}
export interface AgentCompactOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentCompactOutput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentCompactOutput_Transport;
  digest: string;
}
export interface AgentCompactOutput_ContentRef {
  digest: string;
  bytes: number;
}
export interface AgentCreateInput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentCreateInput_RoomLayout {
  primary: AgentCreateInput_SpaceId;
  spaces: AgentCreateInput_SpaceBinding[];
  bindings: AgentCreateInput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentCreateInput_SpaceBinding {
  id: AgentCreateInput_SpaceId;
  package: AgentCreateInput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentCreateInput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentCreateInput_ServiceBinding {
  consumer: AgentCreateInput_SpaceId;
  service: string;
  provider: AgentCreateInput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentCreateInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentCreateInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentCreateInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentCreateInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentDeleteGitHubTokenOutput_AgentGitHubAuthStatus {
  host: string;
  authenticated: boolean;
  tokenSource: AgentDeleteGitHubTokenOutput_AgentGitHubTokenSource | null;
}
export interface AgentDeleteRoleOutput_RoleDetail {
  summary: AgentDeleteRoleOutput_RoleSummary;
  instruction: string;
  digest: string;
}
export interface AgentDeleteRoleOutput_RoleSummary {
  hostCapabilityCeiling?: AgentDeleteRoleOutput_HostCapabilities | null;
  slug: AgentDeleteRoleOutput_RoleSlug;
  location: AgentDeleteRoleOutput_RoleLocation;
  scope: AgentDeleteRoleOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentDeleteRoleOutput_RoleBackend | null;
  backendDisplay?: AgentDeleteRoleOutput_RoleBackendDisplay | null;
  permissions: AgentDeleteRoleOutput_RolePermissions;
  workspace: AgentDeleteRoleOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentDeleteRoleOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentDeleteRoleOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentDeleteRoleOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentDeleteRoleOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentDeleteRoleOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentDeleteRoleOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentDeleteRoleOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentDeleteRoleOutput_AgentBackendPreference | null;
}
export interface AgentDeliverRootOperationInput_Operation {
  opId: string;
  sourceRoot: string;
  targetRoot: string;
  hopCount: number;
  action: AgentDeliverRootOperationInput_Action;
}
export interface AgentDeliverRootOperationInput_AgentSessionCreateInput {
  /**
   * Optional narrowing within the caller's authority. Omit to inherit the caller's host capabilities.
   */
  hostCapabilities?: AgentDeliverRootOperationInput_HostCapabilities;
  /**
   * Root that will own the new Session. Workspace paths are resolved there.
   */
  targetRoot?: string | null;
  /**
   * Revision of the material the caller used to prepare this Session.
   */
  sourceRevision?: string | null;
  /**
   * Digest of an optional patch prepared by the caller.
   */
  patchDigest?: string | null;
  title: string;
  kind?: AgentDeliverRootOperationInput_AgentSessionKind | null;
  /**
   * Baka only, for new Agent conversations. Defaults to delegated. Use direct when the user will work with the Agent directly.
   */
  workMode?: AgentDeliverRootOperationInput_AgentWorkMode | null;
  labels?: string[];
  workspace?: AgentDeliverRootOperationInput_AgentSessionWorkspaceTarget | null;
  role?: AgentDeliverRootOperationInput_RoleSlug | null;
  roleLocation?: AgentDeliverRootOperationInput_RoleLocation | null;
  backend?: AgentDeliverRootOperationInput_AgentBackendPreference | null;
  automaticTitle?: boolean | null;
  tools?: string[] | null;
  /**
   * Optional conversation-specific instructions appended after workspace and role rules.
   */
  systemPrompt?: string | null;
  /**
   * Seed the new conversation from an existing Session prefix instead of starting empty.
   */
  forkFrom?: AgentDeliverRootOperationInput_AgentSessionForkFrom | null;
}
export interface AgentDeliverRootOperationInput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentDeliverRootOperationInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentDeliverRootOperationInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentDeliverRootOperationInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentDeliverRootOperationInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentDeliverRootOperationInput_AgentSessionForkFrom {
  sessionId: string;
  /**
   * Optional turn boundary to fork through; defaults to the end of the source Session.
   */
  turnId?: string | null;
  expectedRevision?: number | null;
}
export interface AgentDeliverRootOperationInput_WorkUpdate {
  answers?: AgentDeliverRootOperationInput_WorkerAnswer[];
  managerSessionId: string;
  bindingId: string;
  version: number;
  snapshot: AgentDeliverRootOperationInput_WorkSnapshot;
  userPreview?: AgentDeliverRootOperationInput_WorkUserProgress | null;
}
export interface AgentDeliverRootOperationInput_WorkerAnswer {
  originalOpId: string;
  runId: AgentDeliverRootOperationInput_RunId;
  outcome: AgentDeliverRootOperationInput_WorkerOutcome;
}
export interface AgentDeliverRootOperationInput_WorkSnapshot {
  member: AgentDeliverRootOperationInput_AgentWorkMember;
  outputSequence: number;
  run?: AgentDeliverRootOperationInput_RunId | null;
  terminal?: AgentDeliverRootOperationInput_Terminal | null;
  summary?: string | null;
  interaction?: AgentDeliverRootOperationInput_WorkInteraction | null;
}
export interface AgentDeliverRootOperationInput_AgentWorkMember {
  rootId: string;
  sessionId: string;
  title: string;
  adopted: boolean;
  archived: boolean;
  working: boolean;
  waiting: boolean;
  failed: boolean;
  preview?: string | null;
  updatedAt: number;
}
/**
 * User turns since the last worker observation. A single publication can
 * cover several runs, and a run can consume several user messages.
 */
export interface AgentDeliverRootOperationInput_WorkUserProgress {
  turns: number;
  preview: string;
  [k: string]: unknown | undefined;
}
export interface AgentDeliverRootOperationInput_WorkerDelivery {
  bindingId: string;
  authorization: string;
}
export interface AgentDeliverRootOperationInput_AgentSessionSendInput {
  /**
   * Owning Root, or use a Root-qualified Session URI in sessionId.
   */
  rootId?: string | null;
  sessionId: string;
  message: string;
  /**
   * Defaults to steer (injects cleanly at the next step boundary without aborting in-flight tools).
   * Pass queue to wait until the current turn finishes before delivering.
   */
  delivery?: AgentDeliverRootOperationInput_AgentSendDelivery | null;
  /**
   * Agent to worker defaults to notify_caller. Use none to silence completion notifications. Baka may use deliver_to_user for a self-contained user request to a delegated worker. Queue the task separately. The Host delivers its successful final text to the original chat without waking Baka. Other outcomes follow normal review.
   */
  onComplete?: AgentDeliverRootOperationInput_AgentSessionNotifyMode | null;
  backend?: AgentDeliverRootOperationInput_AgentBackendPreference | null;
  expectedRunId?: AgentDeliverRootOperationInput_RunId | null;
  attachments?: string[];
  /**
   * Agent member or Session IDs to wake when posting in a Room; plain-text `@Name` in `message` does not wake members.
   */
  mentions?: string[];
  /**
   * Existing Room messageId being replied to.
   */
  replyTo?: string | null;
}
export interface AgentDeliverRootOperationInput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentDeliverRootOperationInput_RunId;
}
/**
 * Metadata manifest for a binary attachment streamed alongside a cross-Root
 * Send or Wake call. Only this manifest (never raw bytes) is persisted in the
 * outbox and hashed into `request_digest`.
 */
export interface AgentDeliverRootOperationInput_CrossRootAttachment {
  /**
   * Attachment stream key in the Host transport `Attachments` map.
   */
  key: string;
  /**
   * Source Session artifact ID on the originating Root (used when streaming on dispatch).
   */
  sourceArtifactId: string;
  name: string;
  mimeType: string;
  bytes: number;
  digest: string;
}
export interface AgentDeliverRootOperationInput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentDismissBakaChoiceOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentDismissBakaChoiceOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentDismissBakaChoiceOutput_AgentBakaChoiceDismissActor | null;
}
export interface AgentExternalUsageLimitsOutput_UsageQuantity {
  used: number;
  limit: number;
  unit?: string | null;
}
export interface AgentGitCompareOutput_AgentGitCompare {
  baseOid: string | null;
  headOid: string;
  entries: AgentGitCompareOutput_AgentGitCompareEntry[];
  patch: AgentGitCompareOutput_GitWorkspaceDiff | null;
}
export interface AgentGitCompareOutput_AgentGitCompareEntry {
  path: AgentGitCompareOutput_WorkspacePath;
  kind: AgentGitCompareOutput_GitChangeKind;
  digest: string;
}
export interface AgentGitCompareOutput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentGitCompareOutput_GitWorkspaceDiff {
  patch: string;
  truncated: boolean;
  skippedFiles: number;
}
export interface AgentGitCompareDiffInput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentGitRevisionsOutput_AgentGitRevisions {
  headBranch: string | null;
  headOid: string | null;
  defaultBase: string | null;
  branches: AgentGitRevisionsOutput_AgentGitBranchEntry[];
  commits: AgentGitRevisionsOutput_AgentGitCommitSummary[];
  remotes: AgentGitRevisionsOutput_AgentGitRemoteRepo[];
  worktrees: AgentGitRevisionsOutput_AgentGitWorktreeEntry[];
}
export interface AgentGitRevisionsOutput_AgentGitBranchEntry {
  name: string;
  oid: string;
  remote: boolean;
}
export interface AgentGitRevisionsOutput_AgentGitCommitSummary {
  oid: string;
  shortOid: string;
  summary: string;
  author: string;
  timestamp: number;
}
export interface AgentGitRevisionsOutput_AgentGitRemoteRepo {
  remote: string;
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGitRevisionsOutput_AgentGitWorktreeEntry {
  path: string;
  name: string;
  branch: string | null;
  headOid: string | null;
  isCurrent: boolean;
  isMain: boolean;
}
export interface AgentGitWorkspaceDiffOutput_GitWorkspaceDiff {
  patch: string;
  truncated: boolean;
  skippedFiles: number;
}
export interface AgentGithubCommentPullRequestInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubCommentPullRequestOutput_AgentGitHubReviewComment {
  id: number;
  author: string;
  body: string;
  createdAt: string;
  htmlUrl: string;
}
export interface AgentGithubPullRequestDetailInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubPullDetail {
  repo: AgentGithubPullRequestDetailOutput_AgentGitHubRepoRef;
  auth: AgentGithubPullRequestDetailOutput_AgentGitHubAuthStatus;
  number: number;
  title: string;
  body: string;
  state: string;
  draft: boolean;
  merged: boolean;
  mergedAt: string | null;
  mergedBy: string | null;
  author: string;
  headRef: string;
  headSha: string;
  baseRef: string;
  baseSha: string;
  additions: number;
  deletions: number;
  changedFiles: number;
  htmlUrl: string;
  files: AgentGithubPullRequestDetailOutput_AgentGitHubPullFile[];
  threads: AgentGithubPullRequestDetailOutput_AgentGitHubReviewThread[];
  reviews: AgentGithubPullRequestDetailOutput_AgentGitHubReviewSummary[];
  issueComments: AgentGithubPullRequestDetailOutput_AgentGitHubReviewComment[];
  patch: AgentGithubPullRequestDetailOutput_GitWorkspaceDiff | null;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubAuthStatus {
  host: string;
  authenticated: boolean;
  tokenSource: AgentGithubPullRequestDetailOutput_AgentGitHubTokenSource | null;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubPullFile {
  path: string;
  previousPath: string | null;
  status: AgentGithubPullRequestDetailOutput_AgentGitHubPullFileStatus;
  additions: number;
  deletions: number;
  digest: string;
  hasPatch: boolean;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubReviewThread {
  id: number;
  path: string;
  side: AgentGithubPullRequestDetailOutput_AgentGitHubDiffSide;
  line: number | null;
  startLine: number | null;
  outdated: boolean;
  diffHunk: string;
  comments: AgentGithubPullRequestDetailOutput_AgentGitHubReviewComment[];
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubReviewComment {
  id: number;
  author: string;
  body: string;
  createdAt: string;
  htmlUrl: string;
}
export interface AgentGithubPullRequestDetailOutput_AgentGitHubReviewSummary {
  id: number;
  author: string;
  state: string;
  body: string;
  submittedAt: string;
}
export interface AgentGithubPullRequestDetailOutput_GitWorkspaceDiff {
  patch: string;
  truncated: boolean;
  skippedFiles: number;
}
export interface AgentGithubPullRequestFileDiffInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubPullRequestsInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubPullRequestsOutput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubPullRequestsOutput_AgentGitHubAuthStatus {
  host: string;
  authenticated: boolean;
  tokenSource: AgentGithubPullRequestsOutput_AgentGitHubTokenSource | null;
}
export interface AgentGithubPullRequestsOutput_AgentGitHubPullSummary {
  number: number;
  title: string;
  state: string;
  draft: boolean;
  author: string;
  headRef: string;
  headSha: string;
  baseRef: string;
  baseSha: string;
  updatedAt: string;
  htmlUrl: string;
}
export interface AgentGithubReplyCommentInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubReplyCommentOutput_AgentGitHubReviewComment {
  id: number;
  author: string;
  body: string;
  createdAt: string;
  htmlUrl: string;
}
export interface AgentGithubSubmitReviewInput_AgentGitHubRepoRef {
  host: string;
  owner: string;
  repo: string;
}
export interface AgentGithubSubmitReviewInput_AgentGitHubDraftReviewComment {
  path: string;
  side: AgentGithubSubmitReviewInput_AgentGitHubDiffSide;
  line: number;
  startLine?: number | null;
  startSide?: AgentGithubSubmitReviewInput_AgentGitHubDiffSide | null;
  body: string;
}
export interface AgentHistoryCheckpointHeadOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentHistoryCheckpointHeadOutput_AgentHistoryCheckpointObject;
}
export interface AgentHistoryCheckpointHeadOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentHistoryCheckpointLoadReceiptInput_RecoveryRef {
  source: AgentHistoryCheckpointLoadReceiptInput_DeploymentRef;
  namespace: AgentHistoryCheckpointLoadReceiptInput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentHistoryCheckpointLoadReceiptInput_RecoveryContract;
  recovery: AgentHistoryCheckpointLoadReceiptInput_RecoveryProtocol;
}
export interface AgentHistoryCheckpointLoadReceiptInput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentHistoryCheckpointLoadReceiptInput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentHistoryCheckpointLoadReceiptInput_Transport;
  digest: string;
}
export interface AgentHistoryCheckpointLoadReceiptInput_AgentHistoryCheckpointRead {
  sessionId: string;
  /**
   * Only the exact currently retained revision is readable; no latest fallback.
   */
  revision: string;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_OperationObservation {
  reference: AgentHistoryCheckpointLoadReceiptOutput_RecoveryRef;
  outcome: AgentHistoryCheckpointLoadReceiptOutput_OperationOutcome;
  cleanup: AgentHistoryCheckpointLoadReceiptOutput_OperationCleanup;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_RecoveryRef {
  source: AgentHistoryCheckpointLoadReceiptOutput_DeploymentRef;
  namespace: AgentHistoryCheckpointLoadReceiptOutput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentHistoryCheckpointLoadReceiptOutput_RecoveryContract;
  recovery: AgentHistoryCheckpointLoadReceiptOutput_RecoveryProtocol;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentHistoryCheckpointLoadReceiptOutput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentHistoryCheckpointLoadReceiptOutput_Transport;
  digest: string;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointLoad {
  head: AgentHistoryCheckpointLoadReceiptOutput_AgentHistoryCheckpointHead;
  inspection: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointInspection;
  state: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointLoadState;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentHistoryCheckpointLoadReceiptOutput_AgentHistoryCheckpointObject;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentHistoryCheckpointLoadReceiptOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentHistoryCheckpointLoadReceiptOutput_AgentHistoryCheckpointObject;
}
/**
 * Sanitized model request parameters for display only. Never exposes
 * provider credentials, HTTP headers, endpoint URLs, or raw body_overlay.
 */
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestContextParameters {
  modelId: string;
  providerId?: string | null;
  connectionSlug: string;
  serviceTier?: string | null;
  thinkingLevel?: AgentHistoryRequestContextOutput_ThinkingLevel | null;
  toolMode?: string | null;
  toolChoice?: string | null;
  maxOutputTokens?: number | null;
  protocol: string;
  wireFormat?: string | null;
  operation?: string | null;
  requestCompression?: string | null;
  [k: string]: unknown | undefined;
}
/**
 * Host-prepared adapter input, not provider tokenization or HTTP wire bytes.
 */
export interface AgentHistoryRequestContextOutput_PreparedContextBreakdown {
  system: AgentHistoryRequestContextOutput_ContextBucket;
  user: AgentHistoryRequestContextOutput_ContextBucket;
  assistant: AgentHistoryRequestContextOutput_ContextBucket;
  /**
   * Messages with the tool role; assistant-embedded results stay in assistant.
   */
  tool: AgentHistoryRequestContextOutput_ContextBucket;
  toolSchemas: AgentHistoryRequestContextOutput_ContextBucket;
  counts: AgentHistoryRequestContextOutput_ContextCounts;
}
export interface AgentHistoryRequestContextOutput_ContextBucket {
  /**
   * UTF-8 text and compact JSON payload bytes counted by the Host heuristic.
   * Excludes file encodings, message metadata, request-level provider options
   * and synthetic framing overhead. Tool definitions are counted in full.
   */
  contentBytes: number;
  /**
   * Heuristic: separately rounded text/JSON bytes / 3, plus message/tool
   * framing and 1024 per media part. Never provider-measured tokens.
   */
  estimatedTokens: number;
}
export interface AgentHistoryRequestContextOutput_ContextCounts {
  messages: number;
  media: number;
  toolCalls: number;
  /**
   * Result parts across both tool and assistant roles.
   */
  toolResults: number;
  tools: number;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestSystemPrompt {
  rendered: string;
  blocks: AgentHistoryRequestContextOutput_AgentHistoryRequestSystemBlock[];
  sources: AgentHistoryRequestContextOutput_AgentHistoryRequestSourceRevision[];
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestSystemBlock {
  kind: AgentHistoryRequestContextOutput_AgentHistoryRequestSystemBlockKind;
  label: string;
  text: string;
  bytes: number;
  estimatedTokens: number;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestSourceRevision {
  kind: string;
  name: string;
  packageId: string;
  entryId: string;
  revision: string;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestCompactionInfo {
  previousCheckpointId?: string | null;
  compactionRecoveryOf?: AgentHistoryRequestContextOutput_ModelAttemptId | null;
  summaryRepairOf?: AgentHistoryRequestContextOutput_ModelAttemptId | null;
  isCompactionRequest: boolean;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_ModelUsage {
  input_tokens?: number | null;
  output_tokens?: number | null;
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  reasoning_tokens?: number | null;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestContextMessage {
  index: number;
  role: AgentHistoryRequestContextOutput_AgentHistoryRequestContextRole;
  isPinnedMemory?: boolean;
  isNativeCheckpoint?: boolean;
  parts: AgentHistoryRequestContextOutput_AgentHistoryRequestContextPart[];
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestOpaqueMetadata {
  opaqueType: string;
  origin?: string | null;
  digest: string;
  bytes: number;
  replayable: boolean;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestMediaDescriptor {
  mediaType: string;
  bytes?: number | null;
  width?: number | null;
  height?: number | null;
  handling: string;
  detail?: string | null;
  mediaRef?: AgentHistoryRequestContextOutput_AgentHistoryRequestMediaRef | null;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestContextOutput_AgentHistoryRequestContextTool {
  name: string;
  description: string;
  inputSchema: unknown;
  contractDigest?: string | null;
  estimatedTokens: number;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestsOutput_AgentHistoryRequest {
  order: AgentHistoryRequestsOutput_HistoryOrder;
  stepId: AgentHistoryRequestsOutput_StepId;
  attemptId: AgentHistoryRequestsOutput_ModelAttemptId;
  modelId: string;
  purpose: AgentHistoryRequestsOutput_ModelPurpose;
  startedAt?: number | null;
  firstTokenAt?: number | null;
  finished?: AgentHistoryRequestsOutput_AgentHistoryRequestFinished | null;
  retry?: AgentHistoryRequestsOutput_AgentHistoryRequestRetry | null;
  estimatedInputTokens: number;
  contextWindow?: number | null;
  inputLimit?: number | null;
  [k: string]: unknown | undefined;
}
/**
 * Lexicographic tree order: original marker sequences followed by the leaf
 * sequence/ordinal. This is presentation order, never a fabricated Root sequence.
 */
export interface AgentHistoryRequestsOutput_HistoryOrder {
  path: number[];
  itemIndex: number;
}
export interface AgentHistoryRequestsOutput_AgentHistoryRequestFinished {
  at: number;
  outcome: AgentHistoryRequestsOutput_UsageOutcome;
  usage: AgentHistoryRequestsOutput_ModelUsage;
  modelTimeMs?: number | null;
  diagnostic?: string | null;
  [k: string]: unknown | undefined;
}
export interface AgentHistoryRequestsOutput_ModelUsage {
  input_tokens?: number | null;
  output_tokens?: number | null;
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  reasoning_tokens?: number | null;
  [k: string]: unknown | undefined;
}
export interface AgentHostPermissionsOutput_HostGrantState {
  grant: AgentHostPermissionsOutput_SystemPermissionGrant;
  state: AgentHostPermissionsOutput_HostPermissionState;
}
export interface AgentJoinedRoomsOutput_AgentJoinedRoomSummary {
  canArchiveAgent?: boolean;
  activity: AgentJoinedRoomsOutput_AgentRoomParticipantActivity;
  sessionId: string;
  membershipId: string;
  title: string;
  hostName: string;
  homeRootId: string;
  roomId: string;
  mode: AgentJoinedRoomsOutput_AgentRoomInviteMode;
  name: string;
  localSessionId?: string | null;
}
export interface AgentListDirectoryInput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentListDirectoryOutput_AgentDirectoryListEntry {
  name: string;
  path: AgentListDirectoryOutput_FileReadPath;
  kind: AgentListDirectoryOutput_AgentFileKind;
}
export interface AgentListDirectoryOutput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentListRootSessionsOutput_AgentSessionSummary {
  hostCapabilities?: AgentListRootSessionsOutput_HostCapabilities;
  id: string;
  kind: AgentListRootSessionsOutput_AgentSessionKind;
  title: string;
  activity: AgentListRootSessionsOutput_AgentSessionActivity;
  workspacePath: string;
  worktreeDirectory?: string | null;
  parentSessionId?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backend?: AgentListRootSessionsOutput_AgentBackendPreference | null;
  hasSystemPrompt?: boolean;
  permissions: AgentListRootSessionsOutput_AgentWorkspacePermissions;
  labels?: string[];
  pinned: boolean;
  archived: boolean;
  revision: number;
  updatedAt: number;
}
export interface AgentListRootSessionsOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentListRootSessionsOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentListRootSessionsOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentListRootSessionsOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentListRootSessionsOutput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentListRootSessionsOutput_AgentWorkspacePermissions {
  access: AgentListRootSessionsOutput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
export interface AgentListRootSessionsOutput_AgentRemotePeerSummary {
  rootId: string;
  name: string;
  online: boolean;
}
export interface AgentLoadHistoryCheckpointOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentLoadHistoryCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentLoadHistoryCheckpointOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentLoadHistoryCheckpointOutput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentLoadHistoryCheckpointOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentLoadHistoryCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentLoadedHistoryCheckpointArtifactInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadedHistoryCheckpointArtifactOutput_AgentCheckpointArtifactChunk {
  artifact: AgentLoadedHistoryCheckpointArtifactOutput_AgentCheckpointArtifact;
  offset: number;
  /**
   * Base64, at most 32 KiB decoded. Empty only at the end.
   */
  data: string;
}
export interface AgentLoadedHistoryCheckpointArtifactOutput_AgentCheckpointArtifact {
  id: string;
  name: string;
  mimeType?: string | null;
  bytes: number;
}
export interface AgentLoadedHistoryCheckpointArtifactsInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadedHistoryCheckpointArtifactsOutput_AgentCheckpointArtifact {
  id: string;
  name: string;
  mimeType?: string | null;
  bytes: number;
}
export interface AgentLoadedHistoryCheckpointAttachmentImageInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadedHistoryCheckpointHistoryInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
/**
 * Byte offset in one message field's UTF-8 text, not a bearer capability.
 */
export interface AgentLoadedHistoryCheckpointHistoryInput_Cursor {
  field?: AgentLoadedHistoryCheckpointHistoryInput_HistoryField;
  position: AgentLoadedHistoryCheckpointHistoryInput_HistoryRowAddress;
  offset: number;
}
export interface AgentLoadedHistoryCheckpointSourceInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadedHistoryCheckpointToolImageInput_AgentCheckpointInspection {
  sourceSessionId: string;
  operationId: string;
}
export interface AgentLoadedMemoriesOutput_LoadedMemory {
  id: string;
  content: string;
  kind: AgentLoadedMemoriesOutput_LoadedMemoryKind;
}
export interface AgentManageMemoryOutput_MemoryCounts {
  pinned: number;
  maxPinned: number;
  hot: number;
  total: number;
}
export interface AgentManageMemoryOutput_ManageMemoryListItem {
  id: string;
  content: string;
  pinned: boolean;
  source: AgentManageMemoryOutput_MemorySource;
  createdAt: number;
  expiresAt?: number | null;
}
export interface AgentManageMemoryListOutput_MemoryCounts {
  pinned: number;
  maxPinned: number;
  hot: number;
  total: number;
}
export interface AgentManageMemoryListOutput_ManageMemoryListItem {
  id: string;
  content: string;
  pinned: boolean;
  source: AgentManageMemoryListOutput_MemorySource;
  createdAt: number;
  expiresAt?: number | null;
}
export interface AgentMarkBakaReadOutput_CallSummary {
  callId: AgentMarkBakaReadOutput_RunId;
  startedAt: number;
  endedAt?: number | null;
  count: number;
  [k: string]: unknown | undefined;
}
export interface AgentMarkBakaReadOutput_CallUtterance {
  callId: AgentMarkBakaReadOutput_RunId;
  sequence: number;
  occurredAt: number;
  speaker: AgentMarkBakaReadOutput_CallSpeaker;
  text: string;
  interrupted: boolean;
  outboxRef?: number | null;
}
/**
 * Most recent discovery association added after a Baka message was published.
 */
export interface AgentMarkBakaReadOutput_AgentBakaDiscoveryLink {
  revision: number;
  messageId: string;
  turnId?: string | null;
  discovery: AgentMarkBakaReadOutput_AgentDiscoveryPublication;
}
export interface AgentMarkBakaReadOutput_AgentDiscoveryPublication {
  recordId: string;
  workerSessionId: string;
  workerTurnId: string;
}
/**
 * Most recent inline choice resolution written in place without advancing the unread cursor.
 */
export interface AgentMarkBakaReadOutput_AgentBakaChoiceResolutionUpdate {
  revision: number;
  sequence: number;
  turnId?: string | null;
  choiceId: string;
  resolution: AgentMarkBakaReadOutput_AgentBakaChoiceResolution;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentMarkBakaReadOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentMarkBakaReadOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentMarkBakaReadOutput_AgentBakaChoiceDismissActor | null;
}
/**
 * Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
 */
export interface AgentMarkBakaReadOutput_AgentBakaOpenChoice {
  sequence: number;
  turnId?: string | null;
  at: number;
  choices: AgentMarkBakaReadOutput_AgentBakaChoicePrompt;
}
/**
 * Non-blocking structured decision prompt attached to a Baka outbox message.
 */
export interface AgentMarkBakaReadOutput_AgentBakaChoicePrompt {
  id: string;
  prompt: string;
  mode: AgentMarkBakaReadOutput_AgentBakaChoiceMode;
  options: AgentMarkBakaReadOutput_AgentBakaChoiceOption[];
  allowOther?: boolean;
  resolution?: AgentMarkBakaReadOutput_AgentBakaChoiceResolution | null;
}
/**
 * One selectable option inside a `BakaChoicePrompt`.
 */
export interface AgentMarkBakaReadOutput_AgentBakaChoiceOption {
  id: string;
  label: string;
  description?: string | null;
}
export interface AgentMarkBakaReadOutput_AgentBakaMessage {
  /**
   * Identifies the worker run when the Host posted its answer directly.
   */
  workerResult?: AgentMarkBakaReadOutput_AgentBakaWorkerResult | null;
  /**
   * Original investigation behind this publication, independent of later Baka Turns.
   */
  discovery?: AgentMarkBakaReadOutput_AgentDiscoveryPublication | null;
  /**
   * Monotonic position in the outbox, starting at 1.
   */
  sequence: number;
  /**
   * Idempotency key chosen by SendUser or assigned by the Host for a worker result.
   */
  messageId: string;
  /**
   * Position within the publication. A worker result always has index zero.
   */
  index: number;
  text: string;
  /**
   * Optional attachments delivered alongside or instead of text.
   */
  attachments?: AgentMarkBakaReadOutput_AgentBakaAttachment[];
  /**
   * Optional non-blocking inline choice card attached to this message.
   */
  choices?: AgentMarkBakaReadOutput_AgentBakaChoicePrompt | null;
  handoff?: AgentMarkBakaReadOutput_AgentBakaHandoff | null;
  /**
   * Milliseconds since the Unix epoch when the message was recorded.
   */
  at: number;
  /**
   * Originating Baka Turn, including for a worker result delivered during a later Turn.
   */
  turnId?: string | null;
  /**
   * Optional user message ID in this Baka session that this message explicitly replies to.
   * Host-validated at publish time; omitted for ordinary adjacent Q&A.
   */
  replyToMessageId?: string | null;
}
export interface AgentMarkBakaReadOutput_AgentBakaWorkerResult {
  rootId: string;
  sessionId: string;
  runId: AgentMarkBakaReadOutput_RunId;
  title: string;
  dispatchId: string;
  row: AgentMarkBakaReadOutput_HistoryRowAddress;
  through: number;
}
/**
 * One attachment delivered by the Baka inside a `SendUser` message.
 * Always owned by the Baka Session itself (zero-byte projected via `CopyArtifact`).
 */
export interface AgentMarkBakaReadOutput_AgentBakaAttachment {
  id: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentMarkBakaReadOutput_AttachmentKind;
}
export interface AgentMarkBakaReadOutput_AgentBakaHandoff {
  rootId?: string | null;
  sessionId: string;
  title?: string | null;
  summary?: string | null;
}
export interface AgentMemoriesOutput_MemoryRecord {
  id: string;
  content: string;
  pinned: boolean;
  source: AgentMemoriesOutput_MemorySource;
  sourceSessionId?: string | null;
  sourceMessageId?: string | null;
  expiresAt?: number | null;
  createdAt: number;
  updatedAt: number;
}
export interface AgentMemoryOutput_MemoryRecord {
  id: string;
  content: string;
  pinned: boolean;
  source: AgentMemoryOutput_MemorySource;
  sourceSessionId?: string | null;
  sourceMessageId?: string | null;
  expiresAt?: number | null;
  createdAt: number;
  updatedAt: number;
}
export interface AgentPrepareCheckpointOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentPrepareCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentPrepareCheckpointOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentPrepareCheckpointOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentPrepareCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentPreviewHistoryCheckpointOutput_AgentHistoryCheckpointSession {
  id: string;
  revision: number;
}
export interface AgentPreviewSpreadsheetInput_WorkspacePath {
  bytesBase64: string;
}
/**
 * Displayed only to the user. Credentials are omitted, but their values remain
 * part of the revision that is explicitly confirmed.
 */
export interface AgentProjectMcpOutput_AgentMcpServerView {
  name: string;
  launch: string;
  environment: string[];
  headers: string[];
  preapproved: boolean;
  readOnlyTools: string[];
}
export interface AgentPublishCheckpointOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentPublishCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentPublishCheckpointOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentPublishCheckpointOutput_AgentCheckpointWorkspaceNotice {
  consistency: AgentPublishCheckpointOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentPublishCheckpointOutput_AgentCheckpointWorkspaceWarning;
}
export interface AgentQuickToolsApplyResultInput_QuickToolsPreferences {
  toolsEnabled: boolean;
  launcherShortcut: string;
  defaultInputSource?: string | null;
  commands?: {
    [k: string]: AgentQuickToolsApplyResultInput_QuickCommandChoice | undefined;
  };
  clipboardHistoryLimit: AgentQuickToolsApplyResultInput_ClipboardHistoryLimit;
  quickQaSyncQuestions: boolean;
  screenshot: AgentQuickToolsApplyResultInput_QuickToolsScreenshotPreferences;
}
export interface AgentQuickToolsApplyResultInput_QuickCommandChoice {
  shortcut?: string | null;
  alias?: string | null;
}
export interface AgentQuickToolsApplyResultInput_QuickToolsScreenshotPreferences {
  color: AgentQuickToolsApplyResultInput_ScreenshotInkColor;
  size: AgentQuickToolsApplyResultInput_ScreenshotInkSize;
  pictureBoxes: boolean;
}
export interface AgentQuickToolsApplyResultInput_QuickToolsPreferenceChange {
  field: string;
  before: unknown;
  after: unknown;
}
export interface AgentQuickToolsApplyResultInput_QuickToolsShortcutFailure {
  field: string;
  shortcut: string;
  reason: AgentQuickToolsApplyResultInput_QuickToolsShortcutFailureReason;
  detail?: string | null;
}
export interface AgentQuickToolsConnectInput_QuickToolsPreferences {
  toolsEnabled: boolean;
  launcherShortcut: string;
  defaultInputSource?: string | null;
  commands?: {
    [k: string]: AgentQuickToolsConnectInput_QuickCommandChoice | undefined;
  };
  clipboardHistoryLimit: AgentQuickToolsConnectInput_ClipboardHistoryLimit;
  quickQaSyncQuestions: boolean;
  screenshot: AgentQuickToolsConnectInput_QuickToolsScreenshotPreferences;
}
export interface AgentQuickToolsConnectInput_QuickCommandChoice {
  shortcut?: string | null;
  alias?: string | null;
}
export interface AgentQuickToolsConnectInput_QuickToolsScreenshotPreferences {
  color: AgentQuickToolsConnectInput_ScreenshotInkColor;
  size: AgentQuickToolsConnectInput_ScreenshotInkSize;
  pictureBoxes: boolean;
}
export interface AgentQuickToolsConnectInput_QuickToolCommandInfo {
  key: string;
  title: string;
  keywords?: string[];
}
export interface AgentQuickToolsConnectOutput_QuickToolsPreferences {
  toolsEnabled: boolean;
  launcherShortcut: string;
  defaultInputSource?: string | null;
  commands?: {
    [k: string]: AgentQuickToolsConnectOutput_QuickCommandChoice | undefined;
  };
  clipboardHistoryLimit: AgentQuickToolsConnectOutput_ClipboardHistoryLimit;
  quickQaSyncQuestions: boolean;
  screenshot: AgentQuickToolsConnectOutput_QuickToolsScreenshotPreferences;
}
export interface AgentQuickToolsConnectOutput_QuickCommandChoice {
  shortcut?: string | null;
  alias?: string | null;
}
export interface AgentQuickToolsConnectOutput_QuickToolsScreenshotPreferences {
  color: AgentQuickToolsConnectOutput_ScreenshotInkColor;
  size: AgentQuickToolsConnectOutput_ScreenshotInkSize;
  pictureBoxes: boolean;
}
export interface AgentQuickToolsConnectOutput_QuickToolsPreferenceChange {
  field: string;
  before: unknown;
  after: unknown;
}
export interface AgentQuickToolsSyncInput_QuickToolsPreferences {
  toolsEnabled: boolean;
  launcherShortcut: string;
  defaultInputSource?: string | null;
  commands?: {
    [k: string]: AgentQuickToolsSyncInput_QuickCommandChoice | undefined;
  };
  clipboardHistoryLimit: AgentQuickToolsSyncInput_ClipboardHistoryLimit;
  quickQaSyncQuestions: boolean;
  screenshot: AgentQuickToolsSyncInput_QuickToolsScreenshotPreferences;
}
export interface AgentQuickToolsSyncInput_QuickCommandChoice {
  shortcut?: string | null;
  alias?: string | null;
}
export interface AgentQuickToolsSyncInput_QuickToolsScreenshotPreferences {
  color: AgentQuickToolsSyncInput_ScreenshotInkColor;
  size: AgentQuickToolsSyncInput_ScreenshotInkSize;
  pictureBoxes: boolean;
}
export interface AgentQuickToolsSyncInput_QuickToolCommandInfo {
  key: string;
  title: string;
  keywords?: string[];
}
export interface AgentReadDocxPreviewInput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentReadFileInput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentReadFileRangeInput_WorkspacePath {
  bytesBase64: string;
}
export interface AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointSnapshot {
  object: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointObject;
  /**
   * Exact Agent archive inventory descriptor bytes, not execution authority.
   */
  inventory: number[];
  /**
   * Exact Agent source-cut descriptor bytes. Never a Root/Session capability.
   */
  cut: number[];
}
export interface AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentReadHistoryCheckpointOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentReadHistoryCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentReadPatchOutput_AgentWorkspacePatch {
  artifactId: string;
  sessionId: string;
  turnId: string;
  baseCommit: string;
  bytes: number;
}
export interface AgentRealtimeConnectionsOutput_RealtimeConnection {
  connectionId: string;
  name: string;
  baseUrl?: string | null;
  [k: string]: unknown | undefined;
}
/**
 * Complete confirms continuous playback of the identified unit or stopped transcript.
 * OpenAI uses session-relative milliseconds. FC and Gemini use local playback offsets.
 */
export interface AgentRealtimePushInput_Playout {
  output: AgentRealtimePushInput_Output;
  transcript_id?: string | null;
  from_ms: number;
  through_ms: number;
  state: AgentRealtimePushInput_Playback;
  aligned_prefix?: string | null;
  [k: string]: unknown | undefined;
}
export interface AgentRequestSystemPermissionOutput_AgentSystemPermissionState {
  grant: AgentRequestSystemPermissionOutput_SystemPermissionGrant;
  effective: boolean;
}
export interface AgentResolveRevealTargetInput_WorkspacePath {
  bytesBase64: string;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentRespondBakaChoiceOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentRespondBakaChoiceOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentRespondBakaChoiceOutput_AgentBakaChoiceDismissActor | null;
}
export interface AgentRestoreSessionCheckpointInput_AgentHistoryCheckpointRead {
  sessionId: string;
  /**
   * Only the exact currently retained revision is readable; no latest fallback.
   */
  revision: string;
}
export interface AgentRestoreSessionCheckpointInput_AgentWorkspacePermissions {
  access: AgentRestoreSessionCheckpointInput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
export interface AgentRestoreSessionCheckpointInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentRestoreSessionCheckpointInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentRestoreSessionCheckpointInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentRestoreSessionCheckpointInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentRestoreSessionCheckpointOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentRestoreSessionCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentRestoreSessionCheckpointOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentRestoreSessionCheckpointOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentRestoreSessionCheckpointOutput_AgentHistoryCheckpointObject;
}
export interface AgentRoleOutput_RoleDetail {
  summary: AgentRoleOutput_RoleSummary;
  instruction: string;
  digest: string;
}
export interface AgentRoleOutput_RoleSummary {
  hostCapabilityCeiling?: AgentRoleOutput_HostCapabilities | null;
  slug: AgentRoleOutput_RoleSlug;
  location: AgentRoleOutput_RoleLocation;
  scope: AgentRoleOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentRoleOutput_RoleBackend | null;
  backendDisplay?: AgentRoleOutput_RoleBackendDisplay | null;
  permissions: AgentRoleOutput_RolePermissions;
  workspace: AgentRoleOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentRoleOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentRoleOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentRoleOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentRoleOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentRoleOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentRoleOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentRoleOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentRoleOutput_AgentBackendPreference | null;
}
export interface AgentRolesOutput_RoleSummary {
  hostCapabilityCeiling?: AgentRolesOutput_HostCapabilities | null;
  slug: AgentRolesOutput_RoleSlug;
  location: AgentRolesOutput_RoleLocation;
  scope: AgentRolesOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentRolesOutput_RoleBackend | null;
  backendDisplay?: AgentRolesOutput_RoleBackendDisplay | null;
  permissions: AgentRolesOutput_RolePermissions;
  workspace: AgentRolesOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentRolesOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentRolesOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentRolesOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentRolesOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentRolesOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentRolesOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentRolesOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentRolesOutput_AgentBackendPreference | null;
}
export interface AgentRoomCoreOutput_RoomLayout {
  primary: AgentRoomCoreOutput_SpaceId;
  spaces: AgentRoomCoreOutput_SpaceBinding[];
  bindings: AgentRoomCoreOutput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentRoomCoreOutput_SpaceBinding {
  id: AgentRoomCoreOutput_SpaceId;
  package: AgentRoomCoreOutput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentRoomCoreOutput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentRoomCoreOutput_ServiceBinding {
  consumer: AgentRoomCoreOutput_SpaceId;
  service: string;
  provider: AgentRoomCoreOutput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentRoomCoreOutput_ActorProfile {
  principal: AgentRoomCoreOutput_Principal;
  name: string;
  avatarId?: string | null;
  [k: string]: unknown | undefined;
}
export interface AgentRoomCoreOutput_Principal {
  member: AgentRoomCoreOutput_MemberId;
  actor: AgentRoomCoreOutput_ActorId;
  [k: string]: unknown | undefined;
}
export interface AgentRoomInvitesOutput_AgentActiveRoomInvite {
  inviteId: string;
  mode: AgentRoomInvitesOutput_AgentRoomInviteMode;
  maxUses: number;
  uses: number;
  expiresAtMs: number;
}
export interface AgentRoomManageInput_RoomLayout {
  primary: AgentRoomManageInput_SpaceId;
  spaces: AgentRoomManageInput_SpaceBinding[];
  bindings: AgentRoomManageInput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageInput_SpaceBinding {
  id: AgentRoomManageInput_SpaceId;
  package: AgentRoomManageInput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentRoomManageInput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageInput_ServiceBinding {
  consumer: AgentRoomManageInput_SpaceId;
  service: string;
  provider: AgentRoomManageInput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_RoomCore {
  layout: AgentRoomManageOutput_RoomLayout;
  actors: AgentRoomManageOutput_ActorProfile[];
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_RoomLayout {
  primary: AgentRoomManageOutput_SpaceId;
  spaces: AgentRoomManageOutput_SpaceBinding[];
  bindings: AgentRoomManageOutput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_SpaceBinding {
  id: AgentRoomManageOutput_SpaceId;
  package: AgentRoomManageOutput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentRoomManageOutput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_ServiceBinding {
  consumer: AgentRoomManageOutput_SpaceId;
  service: string;
  provider: AgentRoomManageOutput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_ActorProfile {
  principal: AgentRoomManageOutput_Principal;
  name: string;
  avatarId?: string | null;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_Principal {
  member: AgentRoomManageOutput_MemberId;
  actor: AgentRoomManageOutput_ActorId;
  [k: string]: unknown | undefined;
}
export interface AgentRoomManageOutput_AgentRoomMessage {
  id: string;
  sequence: number;
  at: number;
  author: AgentRoomManageOutput_AgentRoomAuthor;
  content: AgentRoomManageOutput_AgentRoomContent;
  replyTo?: string | null;
  mentions: string[];
  deliveries: AgentRoomManageOutput_RoomDelivery[];
  publishedEvidence?: AgentRoomManageOutput_AgentPublishedRoomEvidence[];
  editedAt?: number | null;
  deletedAt?: number | null;
  reactions?: AgentRoomManageOutput_AgentRoomReaction[];
  pinned?: boolean;
  deliveryStates?: AgentRoomManageOutput_AgentRoomDeliveryState[];
}
export interface AgentRoomManageOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentRoomManageOutput_RunId;
}
export interface AgentRoomManageOutput_AgentRoomContent {
  text: string;
  attachments: AgentRoomManageOutput_AgentHistoryAttachment[];
}
export interface AgentRoomManageOutput_AgentHistoryAttachment {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentRoomManageOutput_AttachmentKind;
}
export interface AgentRoomManageOutput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
export interface AgentRoomManageOutput_AgentRoomReaction {
  emoji: string;
  actors: AgentRoomManageOutput_AgentRoomActor[];
}
export interface AgentRoomSearchOutput_AgentRoomSearchMatch {
  message: AgentRoomSearchOutput_AgentRoomMessage;
  snippet: string;
}
export interface AgentRoomSearchOutput_AgentRoomMessage {
  id: string;
  sequence: number;
  at: number;
  author: AgentRoomSearchOutput_AgentRoomAuthor;
  content: AgentRoomSearchOutput_AgentRoomContent;
  replyTo?: string | null;
  mentions: string[];
  deliveries: AgentRoomSearchOutput_RoomDelivery[];
  publishedEvidence?: AgentRoomSearchOutput_AgentPublishedRoomEvidence[];
  editedAt?: number | null;
  deletedAt?: number | null;
  reactions?: AgentRoomSearchOutput_AgentRoomReaction[];
  pinned?: boolean;
  deliveryStates?: AgentRoomSearchOutput_AgentRoomDeliveryState[];
}
export interface AgentRoomSearchOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentRoomSearchOutput_RunId;
}
export interface AgentRoomSearchOutput_AgentRoomContent {
  text: string;
  attachments: AgentRoomSearchOutput_AgentHistoryAttachment[];
}
export interface AgentRoomSearchOutput_AgentHistoryAttachment {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentRoomSearchOutput_AttachmentKind;
}
export interface AgentRoomSearchOutput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
export interface AgentRoomSearchOutput_AgentRoomReaction {
  emoji: string;
  actors: AgentRoomSearchOutput_AgentRoomActor[];
}
export interface AgentRoomStateOutput_AgentRoomMember {
  rootId?: string | null;
  rootName?: string | null;
  sessionId: string;
  title: string;
  ownerName?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backendLabel?: string | null;
  sharedRooms?: AgentRoomStateOutput_AgentRoomSharedRoom[];
  workspacePath: string;
  activity: AgentRoomStateOutput_AgentRoomParticipantActivity;
  pendingInteractions?: number;
  archived?: boolean;
  unavailable?: boolean;
  addedAt?: number | null;
  avatarId?: string | null;
  /**
   * Set on a check of a scheduled plan. All checks of one plan share one place in the roster.
   */
  plan?: AgentRoomStateOutput_AgentRoomMemberPlan | null;
}
export interface AgentRoomStateOutput_AgentRoomSharedRoom {
  sessionId: string;
  title: string;
}
export interface AgentRoomStateOutput_AgentRoomMemberPlan {
  id: string;
  checkedAt: number;
}
export interface AgentRoomStateOutput_AgentRoomMessage {
  id: string;
  sequence: number;
  at: number;
  author: AgentRoomStateOutput_AgentRoomAuthor;
  content: AgentRoomStateOutput_AgentRoomContent;
  replyTo?: string | null;
  mentions: string[];
  deliveries: AgentRoomStateOutput_RoomDelivery[];
  publishedEvidence?: AgentRoomStateOutput_AgentPublishedRoomEvidence[];
  editedAt?: number | null;
  deletedAt?: number | null;
  reactions?: AgentRoomStateOutput_AgentRoomReaction[];
  pinned?: boolean;
  deliveryStates?: AgentRoomStateOutput_AgentRoomDeliveryState[];
}
export interface AgentRoomStateOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentRoomStateOutput_RunId;
}
export interface AgentRoomStateOutput_AgentRoomContent {
  text: string;
  attachments: AgentRoomStateOutput_AgentHistoryAttachment[];
}
export interface AgentRoomStateOutput_AgentHistoryAttachment {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentRoomStateOutput_AttachmentKind;
}
export interface AgentRoomStateOutput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
export interface AgentRoomStateOutput_AgentRoomReaction {
  emoji: string;
  actors: AgentRoomStateOutput_AgentRoomActor[];
}
export interface AgentRoomStateOutput_RoomLayout {
  primary: AgentRoomStateOutput_SpaceId;
  spaces: AgentRoomStateOutput_SpaceBinding[];
  bindings: AgentRoomStateOutput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentRoomStateOutput_SpaceBinding {
  id: AgentRoomStateOutput_SpaceId;
  package: AgentRoomStateOutput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentRoomStateOutput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentRoomStateOutput_ServiceBinding {
  consumer: AgentRoomStateOutput_SpaceId;
  service: string;
  provider: AgentRoomStateOutput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentSampleInput_AgentSampleMessage {
  role: AgentSampleInput_AgentSampleRole;
  content: string;
}
/**
 * Selected model and optional service tier, resolved from the connection at admission.
 */
export interface AgentSampleInput_ModelSelection {
  hostRootId?: string | null;
  serviceTier?: string | null;
  connectionId: string;
  modelId: string;
  [k: string]: unknown | undefined;
}
export interface AgentSampleOutput_ModelUsage {
  input_tokens?: number | null;
  output_tokens?: number | null;
  cache_read_tokens?: number | null;
  cache_write_tokens?: number | null;
  reasoning_tokens?: number | null;
  [k: string]: unknown | undefined;
}
export interface AgentSaveGitHubTokenOutput_AgentGitHubAuthStatus {
  host: string;
  authenticated: boolean;
  tokenSource: AgentSaveGitHubTokenOutput_AgentGitHubTokenSource | null;
}
export interface AgentSaveRoleInput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSaveRoleInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSaveRoleInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSaveRoleInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSaveRoleInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSaveRoleOutput_RoleDetail {
  summary: AgentSaveRoleOutput_RoleSummary;
  instruction: string;
  digest: string;
}
export interface AgentSaveRoleOutput_RoleSummary {
  hostCapabilityCeiling?: AgentSaveRoleOutput_HostCapabilities | null;
  slug: AgentSaveRoleOutput_RoleSlug;
  location: AgentSaveRoleOutput_RoleLocation;
  scope: AgentSaveRoleOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentSaveRoleOutput_RoleBackend | null;
  backendDisplay?: AgentSaveRoleOutput_RoleBackendDisplay | null;
  permissions: AgentSaveRoleOutput_RolePermissions;
  workspace: AgentSaveRoleOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentSaveRoleOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentSaveRoleOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSaveRoleOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSaveRoleOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSaveRoleOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSaveRoleOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentSaveRoleOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentSaveRoleOutput_AgentBackendPreference | null;
}
export interface AgentSessionCheckpointRestoreReceiptInput_RecoveryRef {
  source: AgentSessionCheckpointRestoreReceiptInput_DeploymentRef;
  namespace: AgentSessionCheckpointRestoreReceiptInput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentSessionCheckpointRestoreReceiptInput_RecoveryContract;
  recovery: AgentSessionCheckpointRestoreReceiptInput_RecoveryProtocol;
}
export interface AgentSessionCheckpointRestoreReceiptInput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentSessionCheckpointRestoreReceiptInput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentSessionCheckpointRestoreReceiptInput_Transport;
  digest: string;
}
/**
 * Restore files into a new child of a selected directory and rebind the same,
 * unchanged local Session. It never starts a model/tool call or rewinds history.
 */
export interface AgentSessionCheckpointRestoreReceiptInput_AgentSessionCheckpointRestore {
  includeGit?: boolean;
  checkpoint: AgentSessionCheckpointRestoreReceiptInput_AgentHistoryCheckpointRead;
  /**
   * Absolute parent path. The Host captures and validates its directory identity.
   */
  parent: string;
  permissions: AgentSessionCheckpointRestoreReceiptInput_AgentWorkspacePermissions;
  backend: AgentSessionCheckpointRestoreReceiptInput_AgentBackendPreference;
  acceptExternalWritersRisk: boolean;
}
export interface AgentSessionCheckpointRestoreReceiptInput_AgentHistoryCheckpointRead {
  sessionId: string;
  /**
   * Only the exact currently retained revision is readable; no latest fallback.
   */
  revision: string;
}
export interface AgentSessionCheckpointRestoreReceiptInput_AgentWorkspacePermissions {
  access: AgentSessionCheckpointRestoreReceiptInput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
export interface AgentSessionCheckpointRestoreReceiptInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionCheckpointRestoreReceiptInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionCheckpointRestoreReceiptInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionCheckpointRestoreReceiptInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_OperationObservation {
  reference: AgentSessionCheckpointRestoreReceiptOutput_RecoveryRef;
  outcome: AgentSessionCheckpointRestoreReceiptOutput_OperationOutcome;
  cleanup: AgentSessionCheckpointRestoreReceiptOutput_OperationCleanup;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_RecoveryRef {
  source: AgentSessionCheckpointRestoreReceiptOutput_DeploymentRef;
  namespace: AgentSessionCheckpointRestoreReceiptOutput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentSessionCheckpointRestoreReceiptOutput_RecoveryContract;
  recovery: AgentSessionCheckpointRestoreReceiptOutput_RecoveryProtocol;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentSessionCheckpointRestoreReceiptOutput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentSessionCheckpointRestoreReceiptOutput_Transport;
  digest: string;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_AgentSessionCheckpointRestored {
  operation: string;
  sessionId: string;
  sessionRevision: number;
  head: AgentSessionCheckpointRestoreReceiptOutput_AgentHistoryCheckpointHead;
  workspace: AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceSnapshot;
  path: string;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_AgentHistoryCheckpointHead {
  revision: string;
  manifest: AgentSessionCheckpointRestoreReceiptOutput_AgentHistoryCheckpointObject;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_AgentHistoryCheckpointObject {
  digest: string;
  bytes: number;
}
export interface AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceSnapshot {
  consistency: AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceConsistency;
  warning: AgentSessionCheckpointRestoreReceiptOutput_AgentCheckpointWorkspaceWarning;
  inventory: AgentSessionCheckpointRestoreReceiptOutput_AgentHistoryCheckpointObject;
}
export interface AgentSessionCreateInput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSessionCreateInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionCreateInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionCreateInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionCreateInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSessionCreateInput_AgentSessionForkFrom {
  sessionId: string;
  /**
   * Optional turn boundary to fork through; defaults to the end of the source Session.
   */
  turnId?: string | null;
  expectedRevision?: number | null;
}
export interface AgentSessionGroupsOutput_AgentSessionGroup {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
}
export interface AgentSessionListOutput_AgentSessionSummary {
  hostCapabilities?: AgentSessionListOutput_HostCapabilities;
  id: string;
  kind: AgentSessionListOutput_AgentSessionKind;
  title: string;
  activity: AgentSessionListOutput_AgentSessionActivity;
  workspacePath: string;
  worktreeDirectory?: string | null;
  parentSessionId?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backend?: AgentSessionListOutput_AgentBackendPreference | null;
  hasSystemPrompt?: boolean;
  permissions: AgentSessionListOutput_AgentWorkspacePermissions;
  labels?: string[];
  pinned: boolean;
  archived: boolean;
  revision: number;
  updatedAt: number;
}
export interface AgentSessionListOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSessionListOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionListOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionListOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionListOutput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSessionListOutput_AgentWorkspacePermissions {
  access: AgentSessionListOutput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
export interface AgentSessionListOutput_AgentRemotePeerSummary {
  rootId: string;
  name: string;
  online: boolean;
}
/**
 * Selected model and optional service tier, resolved from the connection at admission.
 */
export interface AgentSessionManageInput_ModelSelection {
  hostRootId?: string | null;
  serviceTier?: string | null;
  connectionId: string;
  modelId: string;
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_AgentSessionSummary {
  hostCapabilities?: AgentSessionManageOutput_HostCapabilities;
  id: string;
  kind: AgentSessionManageOutput_AgentSessionKind;
  title: string;
  activity: AgentSessionManageOutput_AgentSessionActivity;
  workspacePath: string;
  worktreeDirectory?: string | null;
  parentSessionId?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backend?: AgentSessionManageOutput_AgentBackendPreference | null;
  hasSystemPrompt?: boolean;
  permissions: AgentSessionManageOutput_AgentWorkspacePermissions;
  labels?: string[];
  pinned: boolean;
  archived: boolean;
  revision: number;
  updatedAt: number;
}
export interface AgentSessionManageOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSessionManageOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionManageOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionManageOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionManageOutput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSessionManageOutput_AgentWorkspacePermissions {
  access: AgentSessionManageOutput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
/**
 * Stable logical Run receipt, independent of activations and the current Session tip.
 */
export interface AgentSessionManageOutput_AgentExecution {
  sessionId: string;
  turnId: string;
  runId: AgentSessionManageOutput_RunId;
  /**
   * Run-local event count, not the root-global transcript cursor.
   */
  highWater: number;
  state: AgentSessionManageOutput_AgentExecutionState;
}
export interface AgentSessionManageOutput_ToolKey {
  attempt: AgentSessionManageOutput_ModelAttemptId;
  call: string;
}
export interface AgentSessionManageOutput_ExternalPublicationKey {
  publication: AgentSessionManageOutput_ExternalPublicationId;
  index: number;
}
export interface AgentSessionManageOutput_RecoveryRef {
  source: AgentSessionManageOutput_DeploymentRef;
  namespace: AgentSessionManageOutput_InstanceId;
  export: string;
  method: string;
  operation: string;
  fingerprint: string;
  contract: AgentSessionManageOutput_RecoveryContract;
  recovery: AgentSessionManageOutput_RecoveryProtocol;
}
export interface AgentSessionManageOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Contract identity for a journal lookup. The original request retains the
 * complete contract; a receipt carries only its digest.
 */
export interface AgentSessionManageOutput_RecoveryContract {
  name: string;
  version: number;
  transport: AgentSessionManageOutput_Transport;
  digest: string;
}
export interface AgentSessionManageOutput_ContentRef {
  digest: string;
  bytes: number;
}
export interface AgentSessionManageOutput_RoomCore {
  layout: AgentSessionManageOutput_RoomLayout;
  actors: AgentSessionManageOutput_ActorProfile[];
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_RoomLayout {
  primary: AgentSessionManageOutput_SpaceId;
  spaces: AgentSessionManageOutput_SpaceBinding[];
  bindings: AgentSessionManageOutput_ServiceBinding[];
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_SpaceBinding {
  id: AgentSessionManageOutput_SpaceId;
  package: AgentSessionManageOutput_PackageRef;
  entry: string;
  config: unknown;
  authority: AgentSessionManageOutput_AuthorityPlacement;
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_ServiceBinding {
  consumer: AgentSessionManageOutput_SpaceId;
  service: string;
  provider: AgentSessionManageOutput_SpaceId;
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_ActorProfile {
  principal: AgentSessionManageOutput_Principal;
  name: string;
  avatarId?: string | null;
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_Principal {
  member: AgentSessionManageOutput_MemberId;
  actor: AgentSessionManageOutput_ActorId;
  [k: string]: unknown | undefined;
}
export interface AgentSessionManageOutput_AgentRoomMessage {
  id: string;
  sequence: number;
  at: number;
  author: AgentSessionManageOutput_AgentRoomAuthor;
  content: AgentSessionManageOutput_AgentRoomContent;
  replyTo?: string | null;
  mentions: string[];
  deliveries: AgentSessionManageOutput_RoomDelivery[];
  publishedEvidence?: AgentSessionManageOutput_AgentPublishedRoomEvidence[];
  editedAt?: number | null;
  deletedAt?: number | null;
  reactions?: AgentSessionManageOutput_AgentRoomReaction[];
  pinned?: boolean;
  deliveryStates?: AgentSessionManageOutput_AgentRoomDeliveryState[];
}
export interface AgentSessionManageOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentSessionManageOutput_RunId;
}
export interface AgentSessionManageOutput_AgentRoomContent {
  text: string;
  attachments: AgentSessionManageOutput_AgentHistoryAttachment[];
}
export interface AgentSessionManageOutput_AgentHistoryAttachment {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentSessionManageOutput_AttachmentKind;
}
export interface AgentSessionManageOutput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
export interface AgentSessionManageOutput_AgentRoomReaction {
  emoji: string;
  actors: AgentSessionManageOutput_AgentRoomActor[];
}
export interface AgentSessionMetadataOutput_AgentSessionMetadataItem {
  id: string;
  kind: AgentSessionMetadataOutput_AgentSessionKind;
  title: string;
  workspacePath?: string | null;
  parentSessionId?: string | null;
  ancestorIds: string[];
  archived: boolean;
  [k: string]: unknown | undefined;
}
export interface AgentSessionReadInput_AgentSessionRowLookup {
  through?: number | null;
  position: AgentSessionReadInput_HistoryRowAddress;
  field?: AgentSessionReadInput_HistoryField;
}
export interface AgentSessionReadOutput_AgentSessionReadOutput {
  session: AgentSessionReadOutput_AgentSessionSummary;
  systemPrompt?: string | null;
  run?: AgentSessionReadOutput_AgentSessionRunOverview | null;
  pendingInteractions?: AgentSessionReadOutput_InteractionRecord[];
  queuedMessages?: AgentSessionReadOutput_AgentQueuedMessageOverview[];
  queueRevision?: number | null;
  liveOutputPreview?: string | null;
  room?: AgentSessionReadOutput_AgentRoomOverview | null;
  transcript?: AgentSessionReadOutput_AgentSessionTranscript | null;
}
export interface AgentSessionReadOutput_AgentSessionSummary {
  hostCapabilities?: AgentSessionReadOutput_HostCapabilities;
  id: string;
  kind: AgentSessionReadOutput_AgentSessionKind;
  title: string;
  activity: AgentSessionReadOutput_AgentSessionActivity;
  workspacePath: string;
  worktreeDirectory?: string | null;
  parentSessionId?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backend?: AgentSessionReadOutput_AgentBackendPreference | null;
  hasSystemPrompt?: boolean;
  permissions: AgentSessionReadOutput_AgentWorkspacePermissions;
  labels?: string[];
  pinned: boolean;
  archived: boolean;
  revision: number;
  updatedAt: number;
}
export interface AgentSessionReadOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentSessionReadOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionReadOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionReadOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionReadOutput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSessionReadOutput_AgentWorkspacePermissions {
  access: AgentSessionReadOutput_AgentWorkspaceAccess;
  requestPermissions: boolean;
}
export interface AgentSessionReadOutput_AgentSessionRunOverview {
  runId: AgentSessionReadOutput_RunId;
  state: string;
  stopped: boolean;
  error?: string | null;
  /**
   * Single-line preview of the latest completed Run's final assistant reply.
   */
  replyPreview?: string | null;
  blockers?: string[];
  /**
   * Artifacts produced by tools or cells during this Run (with canonical maka:// URIs).
   */
  artifacts?: AgentSessionReadOutput_AgentSessionAttachmentEntry[];
}
export interface AgentSessionReadOutput_AgentSessionAttachmentEntry {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentSessionReadOutput_AttachmentKind;
  /**
   * Pass directly to Read({ path }), VideoView({ path }), or SessionSend({ attachments }).
   */
  resourcePath?: string | null;
}
export interface AgentSessionReadOutput_InteractionRecord {
  execution: AgentSessionReadOutput_ExecutionIdentity;
  requestId: string;
  createdAt: number;
  request: AgentSessionReadOutput_InteractionRequest;
  outcome: AgentSessionReadOutput_InteractionOutcome | null;
}
export interface AgentSessionReadOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: AgentSessionReadOutput_RunId;
}
/**
 * Captured authority, never silently upgraded by resolving a current binding.
 */
export interface AgentSessionReadOutput_PermissionBasis {
  boundaryRevision: number;
  binding: AgentSessionReadOutput_BindingStamp;
}
export interface AgentSessionReadOutput_BindingStamp {
  id: string;
  permissionEpoch: number;
}
export interface AgentSessionReadOutput_Permissions {
  filesystem: AgentSessionReadOutput_Rule[];
  network: AgentSessionReadOutput_Network;
}
/**
 * Paths have executor-native meaning. Validate and materialize them on the
 * execution host, never on a remote Desktop. This document alone grants nothing.
 */
export interface AgentSessionReadOutput_Rule {
  path: string;
  scope: AgentSessionReadOutput_Scope;
  access: AgentSessionReadOutput_Access;
}
/**
 * Destination authority, independent of the upstream proxy used to reach it.
 * A domain grant does not authorize its subdomains or other ports.
 */
export interface AgentSessionReadOutput_Destination {
  host: string;
  port: number;
}
export interface AgentSessionReadOutput_ToolKey {
  attempt: AgentSessionReadOutput_ModelAttemptId;
  call: string;
}
export interface AgentSessionReadOutput_PermissionRequest {
  reason: string;
  command?: AgentSessionReadOutput_PermissionCommand | null;
  permissions: AgentSessionReadOutput_Permissions;
  /**
   * Network access granted for this request covers only later requests from
   * the same source; filesystem access covers all of them. Requests stored
   * before sources were recorded decode as Web, the only source that could
   * be granted network access then.
   */
  source?: AgentSessionReadOutput_PermissionSource;
}
export interface AgentSessionReadOutput_PermissionCommand {
  command: string;
  cwd: string;
}
export interface AgentSessionReadOutput_InteractionQuestion {
  question: string;
  /**
   * @minItems 2
   * @maxItems 3
   */
  options:
    | [AgentSessionReadOutput_QuestionOption, AgentSessionReadOutput_QuestionOption]
    | [
        AgentSessionReadOutput_QuestionOption,
        AgentSessionReadOutput_QuestionOption,
        AgentSessionReadOutput_QuestionOption,
      ];
}
export interface AgentSessionReadOutput_QuestionOption {
  label: string;
  description?: string;
}
export interface AgentSessionReadOutput_FormRequester {
  name: string;
  source?: string | null;
}
export interface AgentSessionReadOutput_FormOption {
  value: string;
  label: string;
}
export interface AgentSessionReadOutput_GrantTarget {
  providerId: string;
  contractId: string;
  serverId: string;
  toolName: string;
  capability: AgentSessionReadOutput_GrantCapability;
  scope: AgentSessionReadOutput_GrantScope;
  [k: string]: unknown | undefined;
}
export interface AgentSessionReadOutput_SystemPermissionApplicationLocation {
  fileUrl: string;
  stateDomain: string;
}
export interface AgentSessionReadOutput_AgentQueuedMessageOverview {
  messageId: string;
  text: string;
  editableByCaller: boolean;
}
export interface AgentSessionReadOutput_AgentRoomOverview {
  topic?: string;
  members?: AgentSessionReadOutput_AgentRoomMember[];
  pinnedMessageIds?: string[];
}
export interface AgentSessionReadOutput_AgentRoomMember {
  rootId?: string | null;
  rootName?: string | null;
  sessionId: string;
  title: string;
  ownerName?: string | null;
  roleName?: string | null;
  roleSlug?: string | null;
  backendLabel?: string | null;
  sharedRooms?: AgentSessionReadOutput_AgentRoomSharedRoom[];
  workspacePath: string;
  activity: AgentSessionReadOutput_AgentRoomParticipantActivity;
  pendingInteractions?: number;
  archived?: boolean;
  unavailable?: boolean;
  addedAt?: number | null;
  avatarId?: string | null;
  /**
   * Set on a check of a scheduled plan. All checks of one plan share one place in the roster.
   */
  plan?: AgentSessionReadOutput_AgentRoomMemberPlan | null;
}
export interface AgentSessionReadOutput_AgentRoomSharedRoom {
  sessionId: string;
  title: string;
}
export interface AgentSessionReadOutput_AgentRoomMemberPlan {
  id: string;
  checkedAt: number;
}
export interface AgentSessionReadOutput_AgentTranscriptEntry {
  role: string;
  turnId?: string | null;
  messageId?: string | null;
  toolName?: string | null;
  status?: string | null;
  /**
   * Pass to Read({ path }) to inspect the full output of this tool call.
   */
  resultPath?: string | null;
  offset?: number | null;
  totalBytes?: number | null;
  sourceCitation?: boolean;
  attachments?: AgentSessionReadOutput_AgentSessionAttachmentEntry[];
  text: string;
}
export interface AgentSessionReadOutput_AgentRoomPostEntry {
  id: string;
  sequence: number;
  at: number;
  author: AgentSessionReadOutput_AgentRoomAuthor;
  authorName?: string | null;
  text: string;
  attachments?: AgentSessionReadOutput_AgentRoomAttachmentEntry[];
  replyTo?: string | null;
  mentions?: string[];
  deliveries?: AgentSessionReadOutput_RoomDelivery[];
  publishedEvidence?: AgentSessionReadOutput_AgentPublishedRoomEvidence[];
  deliveryStates?: AgentSessionReadOutput_AgentRoomDeliveryState[];
  reactions?: AgentSessionReadOutput_AgentRoomReaction[];
  pinned?: boolean;
  editedAt?: number | null;
  deleted?: boolean;
}
export interface AgentSessionReadOutput_AgentRoomAttachmentEntry {
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentSessionReadOutput_AttachmentKind;
  /**
   * Pass directly to Read({ path }) to inspect this Room attachment.
   */
  resourcePath?: string | null;
}
export interface AgentSessionReadOutput_AgentPublishedRoomEvidence {
  uri: string;
  name: string;
  digest: string;
  bytes: number;
}
export interface AgentSessionReadOutput_AgentRoomReaction {
  emoji: string;
  actors: AgentSessionReadOutput_AgentRoomActor[];
}
export interface AgentSessionReadOutput_AgentSessionSourcePage {
  role: AgentSessionReadOutput_AgentSessionSourceRole;
  offset: number;
  totalBytes: number;
  text: string;
  next: AgentSessionReadOutput_AgentSessionSourceNext | null;
}
export interface AgentSessionSendInput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentSessionSendInput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentSessionSendInput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentSessionSendInput_ExecutorEffort | null;
  runtime?: string | null;
}
export interface AgentSetProjectMcpDecisionInput_AgentWorkspace {
  /**
   * Native owner allocation; never accepted from a caller as workspace authority.
   */
  worktree?: AgentSetProjectMcpDecisionInput_Binding | null;
  /**
   * Optional membership in this Agent's canonical Project catalog.
   */
  projectId?: string | null;
  path: string;
}
/**
 * Immutable allocation intent, not the current child branch or HEAD.
 */
export interface AgentSetProjectMcpDecisionInput_Binding {
  id: string;
  common_dir: string;
  source: string;
  base_commit: string;
  directory: string;
}
export interface AgentSkillCandidatesOutput_AgentSkillCandidate {
  reference: string;
  name: string;
  description: string;
  invocation: string;
  [k: string]: unknown | undefined;
}
export interface AgentSnapshotPatchOutput_AgentWorkspacePatch {
  artifactId: string;
  sessionId: string;
  turnId: string;
  baseCommit: string;
  bytes: number;
}
export interface AgentSystemPermissionStatusOutput_AgentSystemPermissionState {
  grant: AgentSystemPermissionStatusOutput_SystemPermissionGrant;
  effective: boolean;
}
export interface AgentWatchBakaOutboxOutput_CallSummary {
  callId: AgentWatchBakaOutboxOutput_RunId;
  startedAt: number;
  endedAt?: number | null;
  count: number;
  [k: string]: unknown | undefined;
}
export interface AgentWatchBakaOutboxOutput_CallUtterance {
  callId: AgentWatchBakaOutboxOutput_RunId;
  sequence: number;
  occurredAt: number;
  speaker: AgentWatchBakaOutboxOutput_CallSpeaker;
  text: string;
  interrupted: boolean;
  outboxRef?: number | null;
}
/**
 * Most recent discovery association added after a Baka message was published.
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaDiscoveryLink {
  revision: number;
  messageId: string;
  turnId?: string | null;
  discovery: AgentWatchBakaOutboxOutput_AgentDiscoveryPublication;
}
export interface AgentWatchBakaOutboxOutput_AgentDiscoveryPublication {
  recordId: string;
  workerSessionId: string;
  workerTurnId: string;
}
/**
 * Most recent inline choice resolution written in place without advancing the unread cursor.
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaChoiceResolutionUpdate {
  revision: number;
  sequence: number;
  turnId?: string | null;
  choiceId: string;
  resolution: AgentWatchBakaOutboxOutput_AgentBakaChoiceResolution;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentWatchBakaOutboxOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentWatchBakaOutboxOutput_AgentBakaChoiceDismissActor | null;
}
/**
 * Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaOpenChoice {
  sequence: number;
  turnId?: string | null;
  at: number;
  choices: AgentWatchBakaOutboxOutput_AgentBakaChoicePrompt;
}
/**
 * Non-blocking structured decision prompt attached to a Baka outbox message.
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaChoicePrompt {
  id: string;
  prompt: string;
  mode: AgentWatchBakaOutboxOutput_AgentBakaChoiceMode;
  options: AgentWatchBakaOutboxOutput_AgentBakaChoiceOption[];
  allowOther?: boolean;
  resolution?: AgentWatchBakaOutboxOutput_AgentBakaChoiceResolution | null;
}
/**
 * One selectable option inside a `BakaChoicePrompt`.
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaChoiceOption {
  id: string;
  label: string;
  description?: string | null;
}
export interface AgentWatchBakaOutboxOutput_AgentBakaMessage {
  /**
   * Identifies the worker run when the Host posted its answer directly.
   */
  workerResult?: AgentWatchBakaOutboxOutput_AgentBakaWorkerResult | null;
  /**
   * Original investigation behind this publication, independent of later Baka Turns.
   */
  discovery?: AgentWatchBakaOutboxOutput_AgentDiscoveryPublication | null;
  /**
   * Monotonic position in the outbox, starting at 1.
   */
  sequence: number;
  /**
   * Idempotency key chosen by SendUser or assigned by the Host for a worker result.
   */
  messageId: string;
  /**
   * Position within the publication. A worker result always has index zero.
   */
  index: number;
  text: string;
  /**
   * Optional attachments delivered alongside or instead of text.
   */
  attachments?: AgentWatchBakaOutboxOutput_AgentBakaAttachment[];
  /**
   * Optional non-blocking inline choice card attached to this message.
   */
  choices?: AgentWatchBakaOutboxOutput_AgentBakaChoicePrompt | null;
  handoff?: AgentWatchBakaOutboxOutput_AgentBakaHandoff | null;
  /**
   * Milliseconds since the Unix epoch when the message was recorded.
   */
  at: number;
  /**
   * Originating Baka Turn, including for a worker result delivered during a later Turn.
   */
  turnId?: string | null;
  /**
   * Optional user message ID in this Baka session that this message explicitly replies to.
   * Host-validated at publish time; omitted for ordinary adjacent Q&A.
   */
  replyToMessageId?: string | null;
}
export interface AgentWatchBakaOutboxOutput_AgentBakaWorkerResult {
  rootId: string;
  sessionId: string;
  runId: AgentWatchBakaOutboxOutput_RunId;
  title: string;
  dispatchId: string;
  row: AgentWatchBakaOutboxOutput_HistoryRowAddress;
  through: number;
}
/**
 * One attachment delivered by the Baka inside a `SendUser` message.
 * Always owned by the Baka Session itself (zero-byte projected via `CopyArtifact`).
 */
export interface AgentWatchBakaOutboxOutput_AgentBakaAttachment {
  id: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: AgentWatchBakaOutboxOutput_AttachmentKind;
}
export interface AgentWatchBakaOutboxOutput_AgentBakaHandoff {
  rootId?: string | null;
  sessionId: string;
  title?: string | null;
  summary?: string | null;
}
export interface AgentWatchBakaWorkItemsOutput_AgentWorkItem {
  id: string;
  title: string;
  mode: AgentWatchBakaWorkItemsOutput_AgentWorkMode;
  bucket: AgentWatchBakaWorkItemsOutput_AgentWorkBucket;
  statusOverride?: AgentWatchBakaWorkItemsOutput_AgentWorkItemOverride | null;
  members: AgentWatchBakaWorkItemsOutput_AgentWorkMember[];
  openChoices: AgentWatchBakaWorkItemsOutput_AgentBakaOpenChoice[];
  mutedNeedsYou: boolean;
  updatedAt: number;
}
export interface AgentWatchBakaWorkItemsOutput_AgentWorkMember {
  rootId: string;
  sessionId: string;
  title: string;
  adopted: boolean;
  archived: boolean;
  working: boolean;
  waiting: boolean;
  failed: boolean;
  preview?: string | null;
  updatedAt: number;
}
/**
 * Currently open Baka choice card indexed in sequence order for O(1) action-queue reads.
 */
export interface AgentWatchBakaWorkItemsOutput_AgentBakaOpenChoice {
  sequence: number;
  turnId?: string | null;
  at: number;
  choices: AgentWatchBakaWorkItemsOutput_AgentBakaChoicePrompt;
}
/**
 * Non-blocking structured decision prompt attached to a Baka outbox message.
 */
export interface AgentWatchBakaWorkItemsOutput_AgentBakaChoicePrompt {
  id: string;
  prompt: string;
  mode: AgentWatchBakaWorkItemsOutput_AgentBakaChoiceMode;
  options: AgentWatchBakaWorkItemsOutput_AgentBakaChoiceOption[];
  allowOther?: boolean;
  resolution?: AgentWatchBakaWorkItemsOutput_AgentBakaChoiceResolution | null;
}
/**
 * One selectable option inside a `BakaChoicePrompt`.
 */
export interface AgentWatchBakaWorkItemsOutput_AgentBakaChoiceOption {
  id: string;
  label: string;
  description?: string | null;
}
/**
 * Durable terminal record on a `BakaChoicePrompt` (user decision or dismissal).
 */
export interface AgentWatchBakaWorkItemsOutput_AgentBakaChoiceResolution {
  utteranceId?: AgentWatchBakaWorkItemsOutput_FactId | null;
  selectedOptionIds: string[];
  selectedLabels: string[];
  note?: string | null;
  resolvedAt: number;
  /**
   * Stable user message id enqueued for this decision (always present for both Followup and Steering).
   */
  messageId?: string | null;
  /**
   * Turn id created for this decision when delivered as a standalone Followup/new Turn;
   * omitted when steered into an already-active Run step.
   */
  turnId?: string | null;
  /**
   * Present when this card was closed without a user decision (optional reason stored in `note`).
   */
  dismissedBy?: AgentWatchBakaWorkItemsOutput_AgentBakaChoiceDismissActor | null;
}
export interface AgentWatchRolesOutput_RoleSummary {
  hostCapabilityCeiling?: AgentWatchRolesOutput_HostCapabilities | null;
  slug: AgentWatchRolesOutput_RoleSlug;
  location: AgentWatchRolesOutput_RoleLocation;
  scope: AgentWatchRolesOutput_RoleScope;
  path: string;
  name: string;
  description: string;
  enabled: boolean;
  backend?: AgentWatchRolesOutput_RoleBackend | null;
  backendDisplay?: AgentWatchRolesOutput_RoleBackendDisplay | null;
  permissions: AgentWatchRolesOutput_RolePermissions;
  workspace: AgentWatchRolesOutput_RoleWorkspace;
  skills?: string[];
  availability: AgentWatchRolesOutput_RoleAvailability;
  overridden?: boolean;
}
export interface AgentWatchRolesOutput_HostCapabilities {
  desktop?: boolean;
  browser?: boolean;
}
export interface AgentWatchRolesOutput_AgentExecutorSelection {
  hostRootId?: string | null;
  executor: string;
  settings: AgentWatchRolesOutput_ExecutorSettings;
}
/**
 * Executor-owned model selection, independent of Host model connections.
 */
export interface AgentWatchRolesOutput_ExecutorSettings {
  model?: string | null;
  thinkingLevel?: AgentWatchRolesOutput_ExecutorEffort | null;
  runtime?: string | null;
}
/**
 * Human-readable resolution of a role's optional backend for UIs and prompts.
 */
export interface AgentWatchRolesOutput_RoleBackendDisplay {
  label: string;
  sourceName: string;
  hostName?: string | null;
  thinkingLevel?: string | null;
  serviceTier?: string | null;
  backend?: AgentWatchRolesOutput_AgentBackendPreference | null;
}
export interface AgentWatchRoomOutput_AgentRoomLink {
  kind: AgentWatchRoomOutput_AgentRoomLinkKind;
  rttMs: number;
}
export interface AgentWatchSessionGroupsOutput_AgentSessionGroup {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
}
export interface AgentWatchSessionMetadataOutput_AgentSessionMetadataItem {
  id: string;
  kind: AgentWatchSessionMetadataOutput_AgentSessionKind;
  title: string;
  workspacePath?: string | null;
  parentSessionId?: string | null;
  ancestorIds: string[];
  archived: boolean;
  [k: string]: unknown | undefined;
}
export interface ToolProviderCallToolOutput_AgentToolProviderImage {
  data: string;
  mimeType: string;
  detail?: ToolProviderCallToolOutput_ImageDetail | null;
}
export interface ToolProviderListToolsOutput_AgentToolProviderTool {
  name: string;
  description: string;
  inputSchema: unknown;
  nestable?: boolean;
  parallel?: boolean;
  presentation?: string | null;
}
export interface SettingsAssistantPreferencesOutput_MessagePredictionSettings {
  enabled: boolean;
  ordinarySessionsOnly: boolean;
  liveSamplePercent: number;
  catchUpSamplePercent: number;
  /**
   * None or blank selects the localized built-in instructions.
   */
  prompt: string | null;
  /**
   * Optional native model used for predictions in external executor sessions.
   */
  fallbackModel?: SettingsAssistantPreferencesOutput_ModelSelection | null;
}
/**
 * Selected model and optional service tier, resolved from the connection at admission.
 */
export interface SettingsAssistantPreferencesOutput_ModelSelection {
  hostRootId?: string | null;
  serviceTier?: string | null;
  connectionId: string;
  modelId: string;
  [k: string]: unknown | undefined;
}
export interface SettingsAssistantPreferencesOutput_BakaAppearance {
  displayName?: string | null;
  avatar: SettingsAssistantPreferencesOutput_BakaAvatar;
  showCapsuleAvatar: boolean;
}
export interface SettingsAssistantPreferencesOutput_MemoryPolicy {
  enabled: boolean;
  agentReadEnabled: boolean;
}
export interface SettingsAssistantPreferencesOutput_ShellPolicy {
  preference: SettingsAssistantPreferencesOutput_ShellPreference;
  executable: string;
  titles: boolean;
}
export interface SettingsAssistantPreferencesOutput_DecisionPolicy {
  recommendTools: boolean;
  recommendSkills: boolean;
  computerRisk: boolean;
  dynamicEffort: boolean;
}
export interface SettingsAssistantPreferencesOutput_PromptTemplate {
  id: string;
  name: string;
  title: string;
  content: string;
  updatedAt: number;
  pinAction?: SettingsAssistantPreferencesOutput_PromptTemplatePinAction | null;
}
export interface SettingsAssistantPreferencesOutput_SettingsImageGenerationChoice {
  connectionId: string;
  connectionName: string;
  modelId: string;
  label: string;
}
export interface SettingsAssistantPreferencesOutput_StorageLifecyclePolicy {
  coldArchiveAfterDays: number | null;
  archiveExplicitlyArchived: boolean;
  pruneStaleTracesAfterDays: number | null;
}
export interface SettingsAssistantPreferencesOutput_RemoteModelSharingPolicy {
  enabled: boolean;
  allowCoLocated: boolean;
  shareExternalAgents: boolean;
}
export interface SettingsAssistantPreferencesOutput_DictationPolicy {
  target?: SettingsAssistantPreferencesOutput_DictationTarget | null;
  allowLoopback?: boolean;
  language?: string | null;
  prompt?: string | null;
  polish?: SettingsAssistantPreferencesOutput_DictationPolishPolicy;
}
export interface SettingsAssistantPreferencesOutput_DictationPolishPolicy {
  enabled?: boolean;
  connectionId?: string | null;
  modelId?: string | null;
  dictionaryTerms?: string[];
}
export interface SettingsCatalogModelsOutput_SettingsCatalogModel {
  reference: SettingsCatalogModelsOutput_CatalogModelReference;
  label: string;
  contextWindow: number | null;
}
export interface SettingsCatalogModelsOutput_CatalogModelReference {
  provider: string;
  modelId: string;
}
export interface SettingsChannelQueryOutput_SettingsChannel {
  id: string;
  revision: number;
  generation: number;
  installationId: SettingsChannelQueryOutput_InstanceId;
  providerPackage: string;
  channelKind: string;
  enabled: boolean;
  config: unknown;
  credentialConfigured: boolean;
  status: string;
  statusDetail?: string | null;
  updatedAt: number;
  pairings: SettingsChannelQueryOutput_SettingsChannelPairing[];
}
export interface SettingsChannelQueryOutput_SettingsChannelPairing {
  conversationId: string;
  senderId: string;
  decision: SettingsChannelQueryOutput_SettingsChannelPairingDecision;
  generation: number;
  replyDelivered: boolean;
  proactiveEnabled: boolean;
  updatedAt: number;
}
export interface SettingsChannelQueryOutput_SettingsChannelInstallation {
  id: SettingsChannelQueryOutput_InstanceId;
  name: string;
}
export interface SettingsConnectModelShareOutput_ModelShareScopeSummary {
  modelsMode: SettingsConnectModelShareOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsConnectModelShareOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsConnectionUsageLimitsOutput_UsageQuantity {
  used: number;
  limit: number;
  unit?: string | null;
}
export interface SettingsCreateModelShareInviteInput_ShareScope {
  models: SettingsCreateModelShareInviteInput_ModelShareScope;
  externalAgents?: SettingsCreateModelShareInviteInput_ExternalAgentShareScope;
}
export interface SettingsCreateModelShareInviteInput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsCreateModelShareInviteOutput_ShareScope {
  models: SettingsCreateModelShareInviteOutput_ModelShareScope;
  externalAgents: SettingsCreateModelShareInviteOutput_ExternalAgentShareScope;
}
export interface SettingsCreateModelShareInviteOutput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsCreateModelShareInviteOutput_ModelShareScopeSummary {
  modelsMode: SettingsCreateModelShareInviteOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsCreateModelShareInviteOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsDictationConnectionsOutput_DictationConnection {
  basis: SettingsDictationConnectionsOutput_ConnectionVersionBasis;
  name: string;
  [k: string]: unknown | undefined;
}
export interface SettingsDictationConnectionsOutput_ConnectionVersionBasis {
  connectionId: string;
  revision: number;
}
export interface SettingsDictationStatusOutput_DictationPolicy {
  target?: SettingsDictationStatusOutput_DictationTarget | null;
  allowLoopback?: boolean;
  language?: string | null;
  prompt?: string | null;
  polish?: SettingsDictationStatusOutput_DictationPolishPolicy;
}
export interface SettingsDictationStatusOutput_DictationPolishPolicy {
  enabled?: boolean;
  connectionId?: string | null;
  modelId?: string | null;
  dictionaryTerms?: string[];
}
export interface SettingsDictationStatusOutput_SettingsDictationChoice {
  name: string;
  providerName: string;
  basis: SettingsDictationStatusOutput_ConnectionVersionBasis;
  supportedProtocols: SettingsDictationStatusOutput_DictationProtocol[];
  defaultProtocol: SettingsDictationStatusOutput_DictationProtocol;
  defaultModel: string | null;
  audioDestination: SettingsDictationStatusOutput_DictationAudioDestination;
  endpointHost: string | null;
  hasCredential: boolean;
  apiKeyRequired: boolean;
  ready: boolean;
  blockedReason: string | null;
}
export interface SettingsDictationStatusOutput_ConnectionVersionBasis {
  connectionId: string;
  revision: number;
}
export interface SettingsDictationStatusOutput_SettingsDictationResolved {
  connectionId: string;
  name: string | null;
  providerName: string | null;
  basis: SettingsDictationStatusOutput_ConnectionVersionBasis | null;
  protocol: SettingsDictationStatusOutput_DictationProtocol;
  model: string | null;
  audioDestination: SettingsDictationStatusOutput_DictationAudioDestination | null;
  endpointHost: string | null;
  ready: boolean;
  blockedReason: string | null;
}
export interface SettingsDictationStatusOutput_SettingsDictationLocalNativeStatus {
  modelId: string;
  ready: boolean;
  assetsReady: boolean;
  ortReady: boolean;
  blockedReason: string | null;
  detail: string | null;
}
export interface SettingsDictationStatusOutput_SettingsDictationPolishTargetSummary {
  connectionId: string;
  connectionName: string;
  providerName: string;
  modelId: string;
  isLoopback: boolean;
  isBuiltinLocal: boolean;
  endpointHost?: string | null;
}
export interface SettingsListModelSharesOutput_ModelShareSummary {
  shareId: string;
  status: SettingsListModelSharesOutput_ModelShareStatus;
  scope: SettingsListModelSharesOutput_ShareScope;
  scopeSummary: SettingsListModelSharesOutput_ModelShareScopeSummary;
  note: string;
  inviteExpiresAtMs: number;
  grantExpiresAtMs?: number | null;
  tokenLimit?: number | null;
  tokensUsed: number;
  createdAtMs: number;
  updatedAtMs: number;
  redeemedAtMs?: number | null;
  consumerPeerId?: string | null;
  consumerName: string;
  lastSeenAtMs?: number | null;
  revokedAtMs?: number | null;
  connected: boolean;
}
export interface SettingsListModelSharesOutput_ShareScope {
  models: SettingsListModelSharesOutput_ModelShareScope;
  externalAgents: SettingsListModelSharesOutput_ExternalAgentShareScope;
}
export interface SettingsListModelSharesOutput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsListModelSharesOutput_ModelShareScopeSummary {
  modelsMode: SettingsListModelSharesOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsListModelSharesOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsListModelSharesOutput_ModelShareSourceSummary {
  sourceId: string;
  shareId: string;
  providerRootId: string;
  providerPeerId: string;
  providerName: string;
  note: string;
  state: SettingsListModelSharesOutput_ModelShareSourceStatus;
  connectionStatus: SettingsListModelSharesOutput_ModelShareConnectionStatus;
  needsReconnectTicket: boolean;
  alsoInSameServer: boolean;
  scopeSummary: SettingsListModelSharesOutput_ModelShareScopeSummary;
  expiresAtMs?: number | null;
  tokenLimit?: number | null;
  tokensUsed: number;
  createdAtMs: number;
  updatedAtMs: number;
  lastConnectedAtMs?: number | null;
}
export interface SettingsPreviewModelShareOutput_ModelShareScopeSummary {
  modelsMode: SettingsPreviewModelShareOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsPreviewModelShareOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsReissueModelShareInviteOutput_ShareScope {
  models: SettingsReissueModelShareInviteOutput_ModelShareScope;
  externalAgents: SettingsReissueModelShareInviteOutput_ExternalAgentShareScope;
}
export interface SettingsReissueModelShareInviteOutput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsReissueModelShareInviteOutput_ModelShareScopeSummary {
  modelsMode: SettingsReissueModelShareInviteOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsReissueModelShareInviteOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsStorageArchivedSessionsOutput_SettingsStorageArchivedSessionRef {
  sessionId: string;
  revision: number;
}
export interface SettingsStorageCheckpointsOutput_SettingsStorageCheckpointSessionItem {
  sessionId: string;
  sessionTitle: string;
  archived: boolean;
  checkpointCount: number;
  referencedBytes: number;
  reclaimableBytes: number;
  latestModifiedAtMs: number | null;
  active: boolean;
}
export interface SettingsStorageCleanupInput_StorageLifecyclePolicy {
  coldArchiveAfterDays?: number | null;
  archiveExplicitlyArchived?: boolean;
  pruneStaleTracesAfterDays?: number | null;
}
export interface SettingsStorageOverviewOutput_SettingsStorageCategory {
  id: SettingsStorageOverviewOutput_SettingsStorageCategoryId;
  bytes: number;
  reclaimableBytes: number;
  itemCount: number;
  secondaryCount: number;
  warning: boolean;
}
export interface SettingsStorageOverviewOutput_SettingsStorageOverviewDetails {
  artifactBytes: number;
  importedSnapshotBytes: number;
  sharedContentBytes: number;
  searchIndexBytes: number;
  memoryBytes: number;
  memoryEntryCount: number;
  databaseBytes: number;
  databaseCoreBytes: number;
  databaseWalBytes: number;
  databaseFreelistBytes: number;
  pendingContentReleases: number;
  dbstatAvailable: boolean;
  dbstatPending: boolean;
  configBytes: number;
  clientStateBytes: number;
  updatesCacheBytes: number;
  updatesCacheFiles: number;
  hostLogsBytes: number;
  hostLogsFiles: number;
  checkpointOrphanBytes: number;
  checkpointOrphanObjects: number;
  checkpointOrphanSessions: number;
  checkpointActiveOperations: number;
  worktreeOrphanCount: number;
  plugins: SettingsStorageOverviewOutput_SettingsStoragePluginItem[];
}
export interface SettingsStorageOverviewOutput_SettingsStoragePluginItem {
  packageId: string;
  installed: boolean;
  active: boolean;
  versions: number;
  packageBytes: number;
  kvBytes: number;
  dirBytes: number;
  totalBytes: number;
  orphaned: boolean;
  dirName: string | null;
}
export interface SettingsStorageSessionsOutput_SettingsStorageSessionItem {
  sessionId: string;
  revision: number;
  title: string;
  kind: string;
  workspacePath: string | null;
  archived: boolean;
  pinned: boolean;
  working: boolean;
  imported: boolean;
  updatedAtMs: number;
  artifactCount: number;
  artifactBytes: number;
  referencedBytes: number;
  reclaimableBytes: number;
}
export interface SettingsStorageWorktreesOutput_SettingsStorageWorktreeItem {
  id: string;
  sessionId: string | null;
  sessionTitle: string | null;
  sourcePath: string | null;
  branch: string | null;
  bytes: number;
  status: SettingsStorageWorktreesOutput_SettingsStorageWorktreeStatus;
  gitState: SettingsStorageWorktreesOutput_SettingsStorageWorktreeGitState;
  dirty: boolean;
  locked: boolean;
  removable: boolean;
}
export interface SettingsUpdateInput_ConnectionVersionBasis {
  connectionId: string;
  revision: number;
}
export interface SettingsUpdateInput_ConnectionCatalogEntryUpdate {
  name?: string;
  configuration?: {
    [k: string]: unknown | undefined;
  };
  enabled?: boolean;
  enabledModelIds?: string[];
  modelOverrides?: SettingsUpdateInput_Nullable_MapOf_ModelOverride;
  requestBodyOverlay?: {
    [k: string]: unknown | undefined;
  } | null;
}
export interface SettingsUpdateInput_ModelOverride {
  /**
   * Catalog defaults for this connection's model; the request model ID is unchanged.
   */
  catalogModel?: SettingsUpdateInput_CatalogModelReference;
  /**
   * Public adapter contribution name; omitted selects the wire's default.
   */
  adapter?: string;
  /**
   * Code Mode is enabled by default. Set false to select direct tool calls.
   */
  codeMode?: boolean;
  /**
   * Code Mode interpreter; omitted selects JavaScript.
   */
  codeModeLanguage?: SettingsUpdateInput_CodeLanguage;
  /**
   * Independent of Code Mode: select patch editing or structured Edit/Write.
   */
  applyPatch?: boolean;
  thinkingLevels?: SettingsUpdateInput_ThinkingLevel[];
  defaultThinkingLevel?: SettingsUpdateInput_ThinkingLevel;
  vision?: boolean;
  /**
   * Explicit route image declarations; replaces catalog image constraints.
   */
  imageInput?: SettingsUpdateInput_ImageInput | null;
  /**
   * Override total input-plus-output capacity, without subtracting a reply budget.
   */
  contextWindow?: number;
  /**
   * Optional override of the automatic compaction threshold, in retained tokens.
   * By default Host uses 85% of the smaller total window/input ceiling.
   */
  compactionThreshold?: number;
  /**
   * Independent input ceiling; also caps the default compaction input budget.
   */
  inputLimit?: number;
  /**
   * Requested per-step output budget, subject to provider and remaining-capacity caps.
   */
  maxOutputTokens?: number;
  displayName?: string;
  description?: string;
  apiProtocol?: SettingsUpdateInput_ApiProtocol;
  knowledgeCutoff?: string;
  capabilities?: SettingsUpdateInput_ModelOverrideCapabilities;
  modalities?: SettingsUpdateInput_ModelModalities;
  serviceTier?: SettingsUpdateInput_RelayServiceTier;
}
export interface SettingsUpdateInput_CatalogModelReference {
  provider: string;
  modelId: string;
}
/**
 * Route declarations for image input; absent fields remain unknown.
 */
export interface SettingsUpdateInput_ImageInput {
  /**
   * Exact MIME declarations. A generic image modality leaves this unknown.
   */
  mimeTypes?: string[] | null;
  maxPerMessage?: number | null;
  maxPerRequest?: number | null;
  maxBytes?: number | null;
  minWidth?: number | null;
  minHeight?: number | null;
  maxWidth?: number | null;
  maxHeight?: number | null;
  requestBytes?: number | null;
}
/**
 * Vision has one declaration owner: ModelOverride::vision.
 */
export interface SettingsUpdateInput_ModelOverrideCapabilities {
  chat?: boolean;
  reasoning?: boolean;
  functionCalling?: boolean;
  parallelToolCalls?: boolean;
  imageGeneration?: boolean;
  webSearch?: boolean;
}
export interface SettingsUpdateInput_ModelModalities {
  input: SettingsUpdateInput_ModelModality[];
  output: SettingsUpdateInput_ModelModality[];
}
export interface SettingsUpdateModelShareInput_ShareScope {
  models: SettingsUpdateModelShareInput_ModelShareScope;
  externalAgents?: SettingsUpdateModelShareInput_ExternalAgentShareScope;
}
export interface SettingsUpdateModelShareInput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsUpdateModelShareOutput_ShareScope {
  models: SettingsUpdateModelShareOutput_ModelShareScope;
  externalAgents: SettingsUpdateModelShareOutput_ExternalAgentShareScope;
}
export interface SettingsUpdateModelShareOutput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsUpdateModelShareOutput_ModelShareScopeSummary {
  modelsMode: SettingsUpdateModelShareOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsUpdateModelShareOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsUsageOutput_UsageFence {
  schemaVersion: number;
  stateDomain: string;
  sequence: number;
  auxiliarySequence: number;
  cellSequence: number;
  queryDigest: string;
}
export interface SettingsUsageOutput_UsageModelAttempt {
  requestId: string;
  admissionSequence: number;
  origin: SettingsUsageOutput_UsageOrigin;
  sessionId: string | null;
  binding: SettingsUsageOutput_ModelBinding | null;
  modelId: string;
  startedAt: number;
  completedAt: number;
  outcome: SettingsUsageOutput_UsageOutcome;
  usage: SettingsUsageOutput_ModelUsage;
  quote: SettingsUsageOutput_Quote | null;
  costUsd: number | null;
}
export interface SettingsUsageOutput_ExecutionIdentity {
  sessionId: string;
  turnId: string;
  runId: SettingsUsageOutput_RunId;
}
export interface SettingsUsageOutput_AgentStepLink {
  run: SettingsUsageOutput_RunId;
  step: SettingsUsageOutput_StepId;
  attempt: SettingsUsageOutput_ModelAttemptId;
}
export interface SettingsUsageOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
/**
 * Public model identity. Credentials and provider handles never belong here.
 */
export interface SettingsUsageOutput_ModelBinding {
  host_root_id?: string | null;
  connection_id: string;
  connection_slug: string;
  model: string;
  [k: string]: unknown | undefined;
}
export interface SettingsUsageOutput_ModelUsage {
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  [k: string]: unknown | undefined;
}
export interface SettingsUsageOutput_Quote {
  providerId: string;
  revision: number;
  pricing: SettingsUsageOutput_Pricing | null;
}
export interface SettingsUsageOutput_Pricing {
  modelKey: string;
  inputUsdPer1M: number;
  outputUsdPer1M: number;
  cacheReadUsdPer1M?: number;
  cacheWriteUsdPer1M?: number;
}
export interface SettingsUsageOutput_ToolUsage {
  requestId: string;
  source: SettingsUsageOutput_ToolUsageSource;
  name: string;
  binding: SettingsUsageOutput_ModelBinding | null;
  completedAt: number;
  result: SettingsUsageOutput_ToolUsageResult;
  cleanup: SettingsUsageOutput_OperationCleanup | null;
}
/**
 * A Tool Call is distinct from its durable host operation. Origin determines
 * model visibility; it is not an independent flag that can contradict ancestry.
 */
export interface SettingsUsageOutput_ToolCallIdentity {
  tool_call_id: string;
  origin: SettingsUsageOutput_ToolOrigin;
  [k: string]: unknown | undefined;
}
export interface SettingsUsageOutput_ExternalEffectKey {
  task: SettingsUsageOutput_ExternalTaskId;
  operation: string;
}
export interface SettingsUsageOutput_RunOwner {
  deployment: string;
  namespace: SettingsUsageOutput_InstanceId;
}
export interface SettingsUsageOutput_UsageActivityCursor {
  completedAt: number;
  requestId: string;
}
export interface SettingsUsageSummaryOutput_UsageFence {
  schemaVersion: number;
  stateDomain: string;
  sequence: number;
  auxiliarySequence: number;
  cellSequence: number;
  queryDigest: string;
}
export interface SettingsUsageSummaryOutput_SettingsUsageTotals {
  models: SettingsUsageSummaryOutput_UsageModelTotals;
  tools: SettingsUsageSummaryOutput_UsageToolTotals;
  pending: SettingsUsageSummaryOutput_UsagePending;
  /**
   * @maxItems 32
   */
  byProvider: SettingsUsageSummaryOutput_UsageProviderSummary[];
  /**
   * @maxItems 32
   */
  byModel: SettingsUsageSummaryOutput_UsageModelSummary[];
  /**
   * @maxItems 32
   */
  byTool: SettingsUsageSummaryOutput_UsageToolSummary[];
}
export interface SettingsUsageSummaryOutput_UsageModelTotals {
  calls: number;
  success: number;
  error: number;
  aborted: number;
  unknown: number;
  /**
   * Sum of observed durations; unknown outcomes are excluded. Not wall-clock time.
   */
  durationMs: number;
  input: SettingsUsageSummaryOutput_UsageTokens;
  output: SettingsUsageSummaryOutput_UsageTokens;
  cacheRead: SettingsUsageSummaryOutput_UsageTokens;
  cacheWrite: SettingsUsageSummaryOutput_UsageTokens;
  reasoning: SettingsUsageSummaryOutput_UsageTokens;
  cost: SettingsUsageSummaryOutput_UsageCost;
}
/**
 * Sum of reported counters, qualified by calls that omitted this counter.
 */
export interface SettingsUsageSummaryOutput_UsageTokens {
  known: number;
  missing: number;
}
export interface SettingsUsageSummaryOutput_UsageCost {
  knownUsd: number;
  /**
   * Calls without a persisted valuation; includes unpriced calls.
   */
  unvalued: number;
  unpriced: number;
}
export interface SettingsUsageSummaryOutput_UsageToolTotals {
  /**
   * Includes pre-dispatch refusals, which are counted separately below.
   */
  calls: number;
  success: number;
  error: number;
  unknown: number;
  rejected: number;
  /**
   * Known success/error durations; refusals and unknown effects contribute no time.
   */
  durationMs: number;
  /**
   * Only known success/error settlements contribute to observed execution latency.
   */
  meanLatencyMs: number | null;
}
export interface SettingsUsageSummaryOutput_UsagePending {
  models: number;
  tools: number;
}
export interface SettingsUsageSummaryOutput_UsageProviderSummary {
  /**
   * Unknown identity is not inferred from a transport protocol or current settings.
   */
  providerId: string | null;
  totals: SettingsUsageSummaryOutput_UsageModelTotals;
}
export interface SettingsUsageSummaryOutput_UsageModelSummary {
  modelId: string;
  totals: SettingsUsageSummaryOutput_UsageModelTotals;
}
export interface SettingsUsageSummaryOutput_UsageToolSummary {
  name: string;
  totals: SettingsUsageSummaryOutput_UsageToolTotals;
}
export interface SettingsUsageSummaryOutput_UsageGroupCursor {
  group: SettingsUsageSummaryOutput_UsageGroup;
  toolScope: SettingsUsageSummaryOutput_UsageToolScope;
  key: string | null;
}
export interface SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeStatus {
  state: SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeState;
  ready: boolean;
  loaded: boolean;
  source: SettingsVoiceAssetsStatusOutput_SettingsVoiceRuntimeSourceKind;
  managedAssetId: string | null;
  detail: string | null;
}
export interface SettingsVoiceAssetsStatusOutput_SettingsDictationLocalNativeStatus {
  modelId: string;
  ready: boolean;
  assetsReady: boolean;
  ortReady: boolean;
  blockedReason: string | null;
  detail: string | null;
}
export interface SettingsVoiceAssetsStatusOutput_SettingsVoiceAssetItemSummary {
  id: string;
  kind: string;
  modality?: string | null;
  tier?: string | null;
  displayName: string;
  version: string;
  license: string;
  expectedBytes: number;
  installedBytes: number;
  downloadedBytes: number;
  state: SettingsVoiceAssetsStatusOutput_SettingsVoiceAssetInstallState;
  verified: boolean;
  error: string | null;
}
export interface SettingsWatchAssistantPreferencesOutput_MessagePredictionSettings {
  enabled: boolean;
  ordinarySessionsOnly: boolean;
  liveSamplePercent: number;
  catchUpSamplePercent: number;
  /**
   * None or blank selects the localized built-in instructions.
   */
  prompt: string | null;
  /**
   * Optional native model used for predictions in external executor sessions.
   */
  fallbackModel?: SettingsWatchAssistantPreferencesOutput_ModelSelection | null;
}
/**
 * Selected model and optional service tier, resolved from the connection at admission.
 */
export interface SettingsWatchAssistantPreferencesOutput_ModelSelection {
  hostRootId?: string | null;
  serviceTier?: string | null;
  connectionId: string;
  modelId: string;
  [k: string]: unknown | undefined;
}
export interface SettingsWatchAssistantPreferencesOutput_BakaAppearance {
  displayName?: string | null;
  avatar: SettingsWatchAssistantPreferencesOutput_BakaAvatar;
  showCapsuleAvatar: boolean;
}
export interface SettingsWatchAssistantPreferencesOutput_MemoryPolicy {
  enabled: boolean;
  agentReadEnabled: boolean;
}
export interface SettingsWatchAssistantPreferencesOutput_ShellPolicy {
  preference: SettingsWatchAssistantPreferencesOutput_ShellPreference;
  executable: string;
  titles: boolean;
}
export interface SettingsWatchAssistantPreferencesOutput_DecisionPolicy {
  recommendTools: boolean;
  recommendSkills: boolean;
  computerRisk: boolean;
  dynamicEffort: boolean;
}
export interface SettingsWatchAssistantPreferencesOutput_PromptTemplate {
  id: string;
  name: string;
  title: string;
  content: string;
  updatedAt: number;
  pinAction?: SettingsWatchAssistantPreferencesOutput_PromptTemplatePinAction | null;
}
export interface SettingsWatchAssistantPreferencesOutput_SettingsImageGenerationChoice {
  connectionId: string;
  connectionName: string;
  modelId: string;
  label: string;
}
export interface SettingsWatchAssistantPreferencesOutput_StorageLifecyclePolicy {
  coldArchiveAfterDays: number | null;
  archiveExplicitlyArchived: boolean;
  pruneStaleTracesAfterDays: number | null;
}
export interface SettingsWatchAssistantPreferencesOutput_RemoteModelSharingPolicy {
  enabled: boolean;
  allowCoLocated: boolean;
  shareExternalAgents: boolean;
}
export interface SettingsWatchAssistantPreferencesOutput_DictationPolicy {
  target?: SettingsWatchAssistantPreferencesOutput_DictationTarget | null;
  allowLoopback?: boolean;
  language?: string | null;
  prompt?: string | null;
  polish?: SettingsWatchAssistantPreferencesOutput_DictationPolishPolicy;
}
export interface SettingsWatchAssistantPreferencesOutput_DictationPolishPolicy {
  enabled?: boolean;
  connectionId?: string | null;
  modelId?: string | null;
  dictionaryTerms?: string[];
}
export interface SettingsWatchModelSharesOutput_ModelShareSummary {
  shareId: string;
  status: SettingsWatchModelSharesOutput_ModelShareStatus;
  scope: SettingsWatchModelSharesOutput_ShareScope;
  scopeSummary: SettingsWatchModelSharesOutput_ModelShareScopeSummary;
  note: string;
  inviteExpiresAtMs: number;
  grantExpiresAtMs?: number | null;
  tokenLimit?: number | null;
  tokensUsed: number;
  createdAtMs: number;
  updatedAtMs: number;
  redeemedAtMs?: number | null;
  consumerPeerId?: string | null;
  consumerName: string;
  lastSeenAtMs?: number | null;
  revokedAtMs?: number | null;
  connected: boolean;
}
export interface SettingsWatchModelSharesOutput_ShareScope {
  models: SettingsWatchModelSharesOutput_ModelShareScope;
  externalAgents: SettingsWatchModelSharesOutput_ExternalAgentShareScope;
}
export interface SettingsWatchModelSharesOutput_ScopedModelRef {
  connectionId: string;
  modelId: string;
}
export interface SettingsWatchModelSharesOutput_ModelShareScopeSummary {
  modelsMode: SettingsWatchModelSharesOutput_ModelShareScopeMode;
  connectionCount: number;
  modelCount: number;
  externalMode: SettingsWatchModelSharesOutput_ModelShareScopeMode;
  externalCount: number;
}
export interface SettingsWatchModelSharesOutput_ModelShareSourceSummary {
  sourceId: string;
  shareId: string;
  providerRootId: string;
  providerPeerId: string;
  providerName: string;
  note: string;
  state: SettingsWatchModelSharesOutput_ModelShareSourceStatus;
  connectionStatus: SettingsWatchModelSharesOutput_ModelShareConnectionStatus;
  needsReconnectTicket: boolean;
  alsoInSameServer: boolean;
  scopeSummary: SettingsWatchModelSharesOutput_ModelShareScopeSummary;
  expiresAtMs?: number | null;
  tokenLimit?: number | null;
  tokensUsed: number;
  createdAtMs: number;
  updatedAtMs: number;
  lastConnectedAtMs?: number | null;
}
export interface ChannelRuntimeChannelInboundSubmitInput_ChannelAttachmentRef {
  mediaId: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: ChannelRuntimeChannelInboundSubmitInput_ChannelAttachmentKind;
}
export interface ChannelRuntimeChannelMediaGetOutput_ChannelAttachmentRef {
  mediaId: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: ChannelRuntimeChannelMediaGetOutput_ChannelAttachmentKind;
}
export interface ChannelRuntimeChannelMediaPutOutput_ChannelAttachmentRef {
  mediaId: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: ChannelRuntimeChannelMediaPutOutput_ChannelAttachmentKind;
}
export interface ChannelRuntimeChannelOutboxPullOutput_ChannelOutboxItem {
  id: number;
  accountId: string;
  generation: number;
  inboxSequence?: number | null;
  bakaOutboxSequence: number;
  chunkIndex: number;
  conversationId: string;
  senderId: string;
  replyTarget: unknown;
  text: string;
  attachments?: ChannelRuntimeChannelOutboxPullOutput_ChannelAttachmentRef[];
  attempts: number;
  lastError?: string | null;
  updatedAt: number;
}
export interface ChannelRuntimeChannelOutboxPullOutput_ChannelAttachmentRef {
  mediaId: string;
  name: string;
  mimeType: string;
  bytes: number;
  kind: ChannelRuntimeChannelOutboxPullOutput_ChannelAttachmentKind;
}
export interface ChannelRuntimeChannelOutboxPullOutput_ChannelFeedbackSnapshot {
  sequence: number;
  conversationId: string;
  senderId: string;
  replyTarget: unknown;
  stage: ChannelRuntimeChannelOutboxPullOutput_ChannelFeedbackStage;
  updatedAt: number;
}
export interface ChannelRuntimeChannelWorkerAccountsOutput_ChannelWorkerAccount {
  id: string;
  revision: number;
  generation: number;
  installationId: ChannelRuntimeChannelWorkerAccountsOutput_InstanceId;
  providerPackage: string;
  channelKind: string;
  config: unknown;
  credentialConfigured: boolean;
  status: string;
  statusDetail?: string | null;
  updatedAt: number;
}
/**
 * Durable recipient, not a registration lease. Re-loading the same package can
 * restore it; another package, Entry or scope cannot inherit its credentials.
 */
export interface SettingsAuthenticationProviderOutput_Identity {
  packageId: string;
  entryId: string;
  scope: string;
  name: string;
}
export interface SettingsAuthenticationProviderOutput_Descriptor {
  label: string;
  /**
   * Offers a user-selected endpoint instead of a named service.
   */
  customEndpoint: boolean;
  configurationSchema: unknown;
  configurationDefaults: unknown;
  authentication: SettingsAuthenticationProviderOutput_Method[];
  /**
   * Whether the provider supports a connection without a stored credential.
   * Presentation metadata; authorization remains the provider's decision.
   */
  anonymous: boolean;
  discovery: boolean;
  usageAuthentication?: SettingsAuthenticationProviderOutput_UsageAuthentication | null;
}
export interface SettingsAuthenticationProviderOutput_Method {
  id: string;
  label: string;
  /**
   * Secret-bearing form input never enters the connection configuration.
   */
  inputSchema: {
    [k: string]: unknown | undefined;
  };
  interactive: boolean;
}
export interface DeploymentManagerRoomSpacesOutput_DeploymentRef {
  stateDomain: string;
  deployment: string;
  revision: number;
}
export interface DeploymentManagerRoomSpacesOutput_InstalledRoomSpacePackage {
  package: DeploymentManagerRoomSpacesOutput_PackageRef;
  version?: string | null;
  presentation?: DeploymentManagerRoomSpacesOutput_PackagePresentation;
  spaces: DeploymentManagerRoomSpacesOutput_RoomSpaceSummary[];
}
export interface DeploymentManagerRoomSpacesOutput_PackageRef {
  id: string;
  revision: string;
}
export interface DeploymentManagerRoomSpacesOutput_PackagePresentation {
  displayName: string;
  description: string;
  icon?: string | null;
  localizations?: {
    [k: string]: DeploymentManagerRoomSpacesOutput_PackageDescription | undefined;
  };
}
/**
 * Author-provided copy for plugin discovery; never an authority declaration.
 */
export interface DeploymentManagerRoomSpacesOutput_PackageDescription {
  displayName: string;
  description: string;
}
/**
 * Public room-space metadata safe to expose to UI pickers (never includes hostEntry).
 */
export interface DeploymentManagerRoomSpacesOutput_RoomSpaceSummary {
  id: string;
  displayName: string;
  description?: string;
  uiRuntime?: DeploymentManagerRoomSpacesOutput_RoomSpaceUiRuntime;
  defaultCompanionSpaces?: string[];
  capabilities?: DeploymentManagerRoomSpacesOutput_RoomSpaceCapability[];
}
export interface TerminalReadDisplayOutput_Metadata {
  size: TerminalReadDisplayOutput_TerminalSize;
  cursor: TerminalReadDisplayOutput_TerminalCursor;
  cursorShape: TerminalReadDisplayOutput_CursorShape;
  cursorBlinking: boolean;
  alternateScreen: boolean;
  truncated: boolean;
  input: TerminalReadDisplayOutput_TerminalInputModes;
  /**
   * Palette overrides only; absence preserves the viewing client's theme.
   */
  palette: [unknown, unknown][];
}
/**
 * Shared by native PTY allocation, input validation and screen rendering.
 */
export interface TerminalReadDisplayOutput_TerminalSize {
  cols: number;
  rows: number;
}
export interface TerminalReadDisplayOutput_TerminalCursor {
  x: number;
  y: number;
  visible: boolean;
}
export interface TerminalReadDisplayOutput_TerminalInputModes {
  applicationCursorKeysMode: boolean;
  mouseTrackingMode: TerminalReadDisplayOutput_MouseTracking;
  mouseEncoding: TerminalReadDisplayOutput_MouseEncoding;
}
export interface TerminalReadDisplayOutput_RowPart {
  buffer: TerminalReadDisplayOutput_Buffer;
  row: number;
  column: number;
  runs: TerminalReadDisplayOutput_Run[];
}
/**
 * Consecutive cells with the same style. `text` includes every blank and
 * combining character. Empty `lengths` means one Unicode scalar per cell;
 * otherwise each entry is the scalar count of one cell, including its base.
 */
export interface TerminalReadDisplayOutput_Run {
  style: TerminalReadDisplayOutput_Style;
  text: string;
  lengths?: number[];
}
/**
 * Cell flags use the terminal's fixed bit layout: inverse=1, bold=2, italic=4,
 * underline=8, wrap=16, wide=32, wide spacer=64, dim=128, hidden=256,
 * strike=512, leading wide spacer=1024, double/curl/dotted/dashed underline
 * =2048/4096/8192/16384. Geometry flags remain attached to their original cell.
 */
export interface TerminalReadDisplayOutput_Style {
  foreground: TerminalReadDisplayOutput_Color;
  background: TerminalReadDisplayOutput_Color;
  flags: number;
  underline?: TerminalReadDisplayOutput_Color | null;
}
/**
 * A read-only directory observation; it does not allocate an execution workspace.
 */
export interface SkillLibraryCandidatesInput_SkillLibraryCandidateDirectory {
  path: string;
}
export interface NotesApplyPatchInput_NoteMoveOp {
  from: string;
  to: string;
}
export interface NotesApplyPatchOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesBacklinksOutput_NoteBacklink {
  note: NotesBacklinksOutput_NoteSummary;
  matchedTargets: string[];
  matchKind: NotesBacklinksOutput_NoteLinkMatchKind;
}
export interface NotesBacklinksOutput_NoteSummary {
  id: string;
  title: string;
  uri: string;
  status: string;
  tags: string[];
  priority?: string | null;
  links: string[];
  linkRefs?: NotesBacklinksOutput_NoteLinkRef[];
  revision: string;
  updatedAt: number;
}
export interface NotesBacklinksOutput_NoteLinkRef {
  syntax: NotesBacklinksOutput_NoteLinkSyntax;
  target: string;
}
export interface NotesCreateOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesEditOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesListOutput_NoteSummary {
  id: string;
  title: string;
  uri: string;
  status: string;
  tags: string[];
  priority?: string | null;
  links: string[];
  linkRefs?: NotesListOutput_NoteLinkRef[];
  revision: string;
  updatedAt: number;
}
export interface NotesListOutput_NoteLinkRef {
  syntax: NotesListOutput_NoteLinkSyntax;
  target: string;
}
export interface NotesListAssetsOutput_NotesAssetInfo {
  id: string;
  uri: string;
  mimeType: string;
  byteLength: number;
  updatedAt: number;
  referencedBy: NotesListAssetsOutput_NotesAssetRef[];
}
export interface NotesListAssetsOutput_NotesAssetRef {
  id: string;
  title: string;
}
export interface NotesMoveFolderOutput_NotesMovedNoteRef {
  fromId: string;
  toId: string;
  revision: string;
}
export interface NotesMoveNoteOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesPatchOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesReadOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
export interface NotesReadOutput_NoteOutlineHeading {
  level: number;
  text: string;
  startLine: number;
  endLine: number;
}
export interface NotesReadAssetOutput_NoteAsset {
  id: string;
  uri: string;
  mimeType: string;
  dataBase64: string;
  byteLength: number;
}
export interface NotesResolveAssetOutput_NotesResolvedAsset {
  id: string;
  uri: string;
  mimeType: string;
  byteLength: number;
  playbackUrl: string;
}
export interface NotesResolveLinkOutput_NoteSummary {
  id: string;
  title: string;
  uri: string;
  status: string;
  tags: string[];
  priority?: string | null;
  links: string[];
  linkRefs?: NotesResolveLinkOutput_NoteLinkRef[];
  revision: string;
  updatedAt: number;
}
export interface NotesResolveLinkOutput_NoteLinkRef {
  syntax: NotesResolveLinkOutput_NoteLinkSyntax;
  target: string;
}
export interface NotesSearchOutput_NoteSearchHit {
  id: string;
  title: string;
  uri: string;
  status: string;
  tags: string[];
  priority?: string | null;
  links: string[];
  linkRefs?: NotesSearchOutput_NoteLinkRef[];
  revision: string;
  updatedAt: number;
  matches?: NotesSearchOutput_NoteSearchMatch[];
}
export interface NotesSearchOutput_NoteLinkRef {
  syntax: NotesSearchOutput_NoteLinkSyntax;
  target: string;
}
export interface NotesSearchOutput_NoteSearchMatch {
  line: number;
  snippet: string;
}
export interface NotesWatchOutput_NotesMovedNoteRef {
  fromId: string;
  toId: string;
  revision: string;
}
export interface NotesWriteOutput_NoteDocument {
  id: string;
  title: string;
  uri: string;
  content: string;
  revision: string;
  updatedAt: number;
}
