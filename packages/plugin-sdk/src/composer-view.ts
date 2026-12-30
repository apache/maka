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

import type {
  AgentAttachmentImageRead,
  AgentChecklist,
  AgentFileCandidates,
  AgentQueue,
  AgentExecution,
  AgentGoalDetail,
  AgentGoalView,
  GoalControl,
  RunId,
  AgentQueueAction,
  AgentQueueMessageResult,
  AgentQueueMutationResult,
  AgentSession,
  AgentToolImageRead,
  AgentWorkspacePermissions,
  AgentWorkspaceAccess,
  HostCapabilities,
  ClientDraftAttachment,
  AgentBackendPreference,
  AgentModelChoice,
  WorkspacePath,
  QuoteRef,
} from './generated/runtime.js';
import type { ServiceMethods } from './generated/methods.js';
import type { UiSubscription } from './workbench.js';

export type ComposerReferenceInsertResult = 'applied' | 'composing' | 'rejected';

export interface ComposerFocusHandle {
  focus(): void;
  blur?(): void;
  bindKey(key: string, action: () => void, options?: { fallback?: boolean }): () => void;
  insertReference?(token: string): Promise<ComposerReferenceInsertResult>;
  insertText?(content: string): Promise<ComposerReferenceInsertResult>;
}

export interface ComposerCommand {
  readonly id: string;
  readonly title: string;
  readonly detail?: string;
  readonly hint?: string;
  readonly trigger: string;
  readonly takesArgument?: boolean;
  run(argument?: string): void | boolean | Promise<void | boolean>;
}

export type ComposerBackend = AgentBackendPreference | null;

export type ComposerModelDetails =
  | { kind: 'loading' }
  | { kind: 'unavailable' }
  | { kind: 'ready'; choice: AgentModelChoice };

export interface ComposerSendAction {
  quotes: QuoteRef[];
  owner: string;
  text: string;
  backend: ComposerBackend;
  attachments: string[];
  delivery?: 'steer' | 'queue';
}

export interface ComposerSendStatus {
  id: string;
  quotes?: QuoteRef[];
  text: string;
  attachments: ClientDraftAttachment[];
  state: 'sending' | 'accepted' | 'failed' | 'unknown';
  detail: string;
  retryable: boolean;
  busy: boolean;
}

export interface ComposerImagePreview {
  source:
    | { kind: 'tool-image'; read: AgentToolImageRead }
    | { kind: 'attachment-image'; read: AgentAttachmentImageRead };
  uri: string;
  width: number;
  height: number;
  restoreFocus?(): boolean;
}

export interface ComposerAttachmentPickerInput {
  readonly visible: boolean;
  readonly disabled: boolean;
  readonly pathLabel: string;
  readonly pathPlaceholder: string;
  readonly uploadLabel: string;
  readonly uploadingLabel: string;
}

export interface ComposerUploadRow {
  id: string;
  name: string;
  kind: 'reading' | 'uploading' | 'failed' | 'unknown';
  error?: string;
  permissionDenied?: boolean;
}

export interface ComposerAttachmentTarget {
  owner: string;
  id: string;
}

/** Native paste payload matching `ComposerPastedFiles` (`RichEditorFile` entries). */
export interface ComposerPaste {
  uris: string[];
  files: { name: string; mime: string; data: Uint8Array }[];
  tooLarge?: { name: string }[];
  /** Original pasted text for terminal path-list guesses, inserted as text if paths do not exist. */
  fallbackText?: string | null;
}

/**
 * Attachment intake request mirrored by `uploads::IntakeInput` (`maka/host` `ComposerIntake`).
 * For `paste`, non-empty `uris` take precedence over `files`. `clipboard` and `paste` emit
 * newline-joined path text via `onText` when any resolved path is a directory; `files` requires
 * regular files.
 */
export type ComposerIntake =
  | { kind: 'clipboard' }
  | ({ kind: 'paste' } & ComposerPaste)
  | { kind: 'files'; paths: string[] };

/** The session owns uploads and receipts; a composer owns their presentation. */
export interface ComposerAttachments<Element = unknown> {
  readonly sessionId: string;
  files(): ClientDraftAttachment[];
  rows(): ComposerUploadRow[];
  ids(): string[];
  picker(): boolean;
  restoring(): boolean;
  error(): string;
  notice(): string;
  recovering(): string | null;
  imageUri(read: AgentAttachmentImageRead): string;
  /** Mount as a component so prop changes retain the native picker owner. */
  renderPicker(input: ComposerAttachmentPickerInput): Element;
  intake(input: Extract<ComposerIntake, { kind: 'files' }>): void;
  intake(input: ComposerIntake, onText: (text: string) => void): void;
  open(target: { owner: string; value: boolean }): void;
  remove(target: ComposerAttachmentTarget): void;
  reportError(reason: unknown): void;
  notify(reason: unknown): void;
  clearNotice(): void;
}

export interface ComposerQueue {
  readonly sessionId: string;
  snapshot(): AgentQueue | null;
  running(): boolean;
  read(messageId: string, expectedRevision: number): Promise<AgentQueueMessageResult>;
  change(expectedRevision: number, edit: AgentQueueAction): Promise<AgentQueueMutationResult>;
}

export interface ComposerPermissions {
  readonly sessionId: string;
  snapshot(): AgentSession | null;
  pending(): boolean;
  error(): string;
  select(input: {
    session: AgentSession;
    settings: AgentWorkspacePermissions;
    capability?: { name: keyof HostCapabilities; value: boolean };
  }): Promise<void>;
}

export interface PendingComposerPermissions {
  readonly id: string;
  access(): AgentWorkspaceAccess | null;
  requestPermissions(): boolean | null;
  pending(): boolean;
  host(): Pick<AgentSession, 'hostCapabilities' | 'hostCapabilityCeiling'>;
  selectHost(name: keyof HostCapabilities, value: boolean): void;
  selectAccess(access: AgentWorkspaceAccess): void;
  selectRequests(request: boolean): void;
}

export interface ComposerGoal {
  view(): AgentGoalView | null;
  pending(): boolean;
  error(): string;
  create(objective: string, tokenBudget: number | null): Promise<boolean>;
  edit(expected: AgentGoalDetail, objective: string): Promise<boolean>;
  change(action: GoalControl, budget?: { tokenBudget: number | null }): Promise<boolean>;
}

type McpConfiguration = Extract<
  ServiceMethods['agent']['projectMcp']['output'],
  { kind: 'configuration' }
>;

export interface ComposerProjectMcp {
  proposal(): McpConfiguration | null;
  pending(): boolean;
  pendingAction?(): 'trust' | 'decline' | null;
  resuming?(): boolean;
  error(): string;
  notice(): string;
  trust(revision: string): Promise<void>;
  decline(revision: string): Promise<void>;
  dismiss(): void;
}

/** A suggested draft is separate from the text the user is editing. */
export interface ComposerPrediction {
  current(): { sourceTurnId: string; text: string } | null;
  dismiss(sourceTurnId: string): void;
}

export interface ComposerChecklistSource {
  read(offset: number, limit?: number): Promise<AgentChecklist>;
  watch(offset: number): Promise<UiSubscription<AgentChecklist>>;
}

export interface ComposerNoteCandidate {
  readonly id: string;
  readonly title: string;
  readonly uri: string;
}

export type ComposerSessionCandidate = AgentSession & {
  readonly rootId?: string;
  readonly rootName?: string;
  readonly isBaka?: boolean;
  readonly resolveSessionId?: () => Promise<string | null>;
};

export interface ComposerCompletionSource {
  files:
    | ((
        query: string,
        directory: WorkspacePath | null,
      ) => Promise<UiSubscription<AgentFileCandidates>>)
    | null;
  skills(input: {
    query: string;
    backend: AgentBackendPreference;
  }): Promise<ServiceMethods['agent']['skillCandidates']['output']>;
  sessions(query: string): Promise<ComposerSessionCandidate[]>;
  notes?(query: string): Promise<readonly ComposerNoteCandidate[]>;
  roles?(query: string): Promise<ServiceMethods['agent']['roles']['output']['roles']>;
  pathLabel(path: WorkspacePath): string;
}

/** A terminal source observed at its exact Run-local fence. Continuing admits a new Run. */
export interface ComposerContinuation {
  readonly source: AgentExecution & {
    readonly state: Extract<
      AgentExecution['state'],
      { kind: 'completed' | 'failed' | 'cancelled' }
    >;
  };
}

export type ComposerSendBlockKind = 'transcript' | 'workspace' | 'attachments' | 'draft';

/** Why sending is currently blocked, tagged with the surface that owns displaying it. */
export interface ComposerSendBlock {
  readonly kind: ComposerSendBlockKind;
  readonly message: string;
  /** Usually clears within a moment; surfaces show it only once it lasts. */
  readonly transient?: boolean;
}

/** A stable projection of the resident session, without its lifecycle or subscriptions. */
export interface ComposerSession<Element = unknown> {
  quotes(): QuoteRef[];
  removeQuote(index: number): void;
  /** Attach or clear a user comment on a draft quote by index. Returns false if rejected. */
  setQuoteNote(index: number, note: string | null): boolean;
  /** Draft quote index whose inline comment editor should be focused, if any. */
  focusedQuote?(): number | null;
  /** Focus or clear inline comment editing for a draft quote. */
  focusQuote?(index: number | null): void;
  /** Jump the conversation transcript to the source message referenced by a reply/quote. */
  jumpToQuote?(quote: QuoteRef): void;
  readonly sessionId: string;
  readonly prediction: ComposerPrediction;
  readonly queue: ComposerQueue;
  readonly attachments: ComposerAttachments<Element>;
  readonly permissions: ComposerPermissions;
  readonly projectMcp: ComposerProjectMcp;
  readonly checklist: ComposerChecklistSource;
  readonly goal?: ComposerGoal;
  readonly completion: ComposerCompletionSource;
  draft(): string;
  previewImage(image: ComposerImagePreview): void;
  openAttachment?(attachment: {
    readonly sessionId: string;
    readonly source: AgentAttachmentImageRead['source'];
    readonly name: string;
    restoreFocus?(): boolean;
  }): void;
  editable(): boolean;
  loading(): boolean;
  sendBlock(): ComposerSendBlock | null;
  backend(): ComposerBackend;
  modelDetails(): ComposerModelDetails;
  refreshModel(): Promise<void>;
  workspace(): string;
  empty(): boolean;
  error(): string;
  dismissError(): void;
  notice(): string;
  sends(): ComposerSendStatus[];
  retrySend(id: string): Promise<void>;
  editSend(id: string): Promise<void>;
  checkSend(id: string): Promise<void>;
  dismissSend(id: string): Promise<void>;
  recovering(): boolean;
  connected(): boolean;
  run(): RunId | null;
  execution(): AgentExecution | null;
  stopping(): boolean;
  continuation(): ComposerContinuation | null;
  continuing(): boolean;
  continueRun(source: AgentExecution, backend: ComposerBackend): Promise<void>;
  metrics(): string;
  /** How much of its model's context the conversation uses, when the model reports a window. */
  contextUsage?(): ComposerContextUsage | null;
  /** Sent user prompts in chronological order for empty-composer history recall. */
  promptHistory?(): readonly string[];
  changeDraft(text: string): void;
  submit(event: { text: string }): void;
  sendRendered(action: ComposerSendAction): void;
  stop(runId: RunId | null): Promise<void>;
}

/** Pass trimmed text for submission and verbatim text when checking draft occupancy. */
export function hasComposerContent(
  text: string,
  attachments: readonly ClientDraftAttachment[],
  quotes: readonly QuoteRef[] = [],
): boolean {
  return text.length > 0 || attachments.length > 0 || quotes.length > 0;
}

export interface ComposerShelfAction {
  readonly label: string;
  readonly onPress: () => void;
  readonly primary?: boolean;
  readonly disabled?: boolean;
}

export interface ComposerShelfStatus {
  readonly tone: 'danger' | 'warning' | 'info';
  readonly message: string;
  readonly detail?: string;
  readonly action?: ComposerShelfAction;
  readonly secondaryAction?: ComposerShelfAction;
  readonly onDismiss?: () => void;
}

export interface ComposerViewInput<Element = unknown> {
  messageTarget?(): string | null;
  session(): ComposerSession<Element> | null;
  pending?(): {
    readonly id: string;
    readonly prediction?: ComposerPrediction;
    readonly completion: ComposerCompletionSource;
    draft(): string;
    workspace(): string;
    backend(): ComposerBackend;
    modelDetails(): ComposerModelDetails;
    permissions: PendingComposerPermissions;
    changeDraft(text: string): void;
    confirmation(): string;
    submit(text: string, expected?: string): void;
    sending(): boolean;
    ready(): boolean;
    files(): { id: string; name: string; bytes: number; imageUri: string | null }[];
    picking(): boolean;
    intake(input: Extract<ComposerIntake, { kind: 'files' }>): void;
    intake(input: ComposerIntake, onText: (text: string) => void): void;
    reportError(reason: unknown): void;
    removeFile(id: string): void;
    openPicker(open: boolean): void;
  } | null;
  attach(node: ComposerFocusHandle): void;
  commands(): ComposerCommand[];
  active(): boolean;
  blocked?(): boolean;
  readonly models: Element;
  readonly request: Element;
  /** Session-scoped status row docked into the composer's top shelf. */
  shelfStatus?(): ComposerShelfStatus | null;
  stopAction(): () => void;
  chooseWorkspace(): void;
  /** Hides workspace controls in empty/hero composer states (e.g. for Baka sessions). */
  hideWorkspace?(): boolean;
  /** Optional product-owned directory switcher, in the existing composer location. */
  readonly workspacePicker?: Element;
  /** Optional product-owned usage limits indicator rendered in the composer toolbar. */
  readonly usageLimits?: Element;
  /** Optional product-owned Agent Role selector rendered in the composer toolbar. */
  readonly role?: Element;
  settings(): void;
  /** The Host has no model connection: a desktop start pane asks for one first. */
  needsConnection?(): boolean;
  dropFiles?(drop: (event: { uris: string[] }) => void): void;
  /** Files dragged from another application are over the conversation. */
  fileDragging?(): boolean;
  /** Optional product-owned content rendered directly above the composer tray. */
  readonly aboveTray?: Element;
  /** Registers a live measurement callback for the composer card so external drags can hit-test drops. */
  measureComposerCard?(measure: (() => Promise<ComposerDropBounds | null>) | null): void;
  /** External drag-and-drop highlight state for the composer card. */
  dropHighlight?(): ComposerDropHighlight | null;
}

export interface ComposerDropBounds {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface ComposerDropHighlight {
  readonly active: boolean;
  readonly label?: string;
}

export type ComposerContextUsage = {
  outputTokensPerSecond: number | null;
  tokens: number;
  window: number;
  /** The count is an estimate or predates the latest additions. */
  approximate: boolean;
};
