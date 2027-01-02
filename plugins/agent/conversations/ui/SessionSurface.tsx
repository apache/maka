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

import { roomRootLabel } from '../../../../products/maka/workbench/app/roomMessage';
import {
  clearSessionReadingPosition,
  loadConversationReadingPosition,
  peekConversationReadingPosition,
  whenSessionScrollIdle,
} from '../../../../products/maka/workbench/app/sessionScrollPosition';
import { createPendingRecovery } from '../../../../products/maka/workbench/app/pendingRecovery';
import { appearance } from '../../../../products/maka/workbench/app/appearance';
import {
  handleTextViewLinkContextMenuSelect,
  textViewLinkContextMenu,
} from '../../../../products/maka/workbench/app/LinkContextMenu';
import {
  batch,
  cleanup,
  untracked,
  computed,
  effect,
  host as nativeShell,
  inputAction,
  signal,
  Scroll,
  Text,
  View,
  keymap,
  windowSize,
  platform,
  reduceMotion,
  Storage,
  type InputRef,
  type ViewRef,
  type Signal,
  type JSX,
} from 'nsh';
import { TextView } from 'nsh/base';
import {
  hasOpenModalSurface,
  WindowDialog,
} from '../../../../products/maka/workbench/app/ModalDialog';
import { resolveSessionWorkspaceCommands } from './bakaWorkspaceUi';
import { CompactComposer } from './CompactComposer';
import { currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import {
  SideComposer,
  SideHeader,
  SideReactions,
} from '../../../../products/maka/workbench/app/SideQuestionCard';
import {
  decodeFilePath,
  fileInvocation,
  interleavePeerGroups,
  matchesBakaMentionQuery,
  PEER_MENTION_LIMIT,
  peerSessionMentions,
  sessionInvocation,
  stripSessionReference,
} from '../../composer/ui/composerCompletionSyntax';
import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { ComputerStageView } from './ComputerStageView';
import { createComputerStage, type ComputerSnapshot } from './computerStageController';
import type { ComputerFrameSource } from './computerFrames';
import type { UiSubscription } from '../../../../packages/plugin-sdk/src/workbench.js';
import {
  hasComposerContent,
  type ComposerSessionCandidate,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { BakaPanel } from '../../../../products/maka/workbench/app/BakaPanel';
import { DiscoveryWorkspace } from '../../../../products/maka/workbench/app/DiscoveryPanel';
import { StageFloatingComposer } from '../../../../products/maka/workbench/app/StageFloatingComposer';
import { ComposerUsageLimits } from '../../../../products/maka/workbench/app/ComposerUsageLimits';
import type {
  SelectionAskMode,
  WorkspacePullRequestTarget,
} from '../../../../packages/plugin-sdk/src/workspace-view.js';
import {
  backendName,
  nativeModelSelection,
  resolveScopedCreateBackend,
  sameBackend,
  sameRoute,
  selectionForChoice,
  unsupportedThinkingLevel,
} from '../../../../products/maka/workbench/app/modelSelection';
import type { UiContext, UiHost } from '../../../../packages/plugin-sdk/src/workbench.js';
import type { StagedFile } from 'maka/host';
import type { ComposerIntake } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type {
  AgentCompletionTarget,
  AgentInteractionResult,
  AgentProject,
  AgentProjectLocation,
  AgentMarkReadResult,
  AgentSession,
  AgentWorkspaceAccess,
  HostCapabilities,
  SettingsAssistantPreferences,
  SettingsPreferencesUpdated,
  ModelSelection,
  RunId,
  UiTarget,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import {
  composerViewContract,
  workspaceViewContract,
  settingsViewContract,
  type WorkspaceViewHandle,
  type WorkspaceFileDropTarget,
  type ConversationShell,
  type ConversationNavigationInput,
  type ConversationSessionInput,
  type ConversationPreviewInput,
  type ConversationCompact,
  type ConversationSessionHandle,
  type ComposerSession,
  type ComposerCompletionSource,
  type ComposerFocusHandle,
  type ComposerDropBounds,
  type ComposerShelfStatus,
  type ComposerViewInput,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { InlineCallout } from '../../../../products/maka/workbench/app/Feedback';
import { draftWriteQueue } from '../../../../products/maka/workbench/app/draftWriteQueue';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import { createFileAccessError } from '../../../../products/maka/workbench/app/fileAccessError';
import { hasSystemPermissionsPage } from '../../../../products/maka/workbench/app/systemPermissionsCore';
import {
  createText,
  createTransientText,
  ActionPending,
  UiError,
  errorText,
  errorMessage,
  message as uiMessage,
  renderText,
} from '../../../../products/maka/workbench/app/text';
import { displayText, tr, type MessageKey } from '../../../../products/maka/workbench/app/locale';
import {
  loadDraft,
  searchSessions,
  type Host,
  type Output,
  type RecentModel,
} from '../../../../products/maka/workbench/app/host';
import type { FloatingSessionInput } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { FloatingOutbox } from '../../../../products/maka/workbench/app/floating/FloatingOutbox';
import { watchFloating } from '../../../../products/maka/workbench/app/floating/watchFloating';
import { settingsValue } from '../../../../products/maka/workbench/app/settingsOperations';
import {
  FONT_SIZES,
  FONT_WEIGHTS,
  resolveInspectorLayoutTransition,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import {
  Header,
  type BrowserHeader,
} from '../../../../products/maka/workbench/app/WorkbenchHeader';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const bodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: useResolvedTheme().terminal ? 16 : 24,
});
import {
  Conversation,
  type CachedHistoryPage,
  type Control,
  type ConversationHandle,
} from './Conversation';
import type { ForwardDestinations, ForwardTarget } from './forwardMessages';
import {
  createSessionHistoryCache,
  createStableProjectionCache,
  EMPTY_HOT_POOL,
  evictHotSession,
  evictRevealSession,
  expireRevealGrace,
  heldPreviousSession,
  hotSessionPoolLimit,
  INITIAL_REVEAL_STATE,
  markRevealReady,
  REVEAL_GRACE_MS,
  resolvePresentedHandle,
  selectRevealSession,
  sessionSlotPresentation,
  touchHotSession,
  type HotSessionPool,
  type SessionRevealState,
} from './sessionPoolCore';
import {
  changePendingWorkspace,
  clipAccessByRole,
  draftCreation,
  prepareDraftSession,
  type DraftTarget,
  recordDraftReceipt,
  setDraftTarget,
  trackDraftCreation,
  draftHostPermissions,
  draftPermissionChange,
  createNewConversationGate,
  hasPendingDraftEdits,
  resolveHostHomeDirectory,
  stashPendingDraft,
  takePendingDraft,
} from './draftPermissions';
import { createSessionSwitchCoordinator } from './sessionSwitchCoordinator';
import { encodeImportSettingsPage } from '../../../../products/maka/workbench/app/importConversationCore';
import {
  RecallSearch,
  type RecallAnchor,
  type RecallTarget,
} from '../../../../products/maka/workbench/app/RecallSearch';
import { createWindowForeground } from '../../../../products/maka/workbench/app/activation';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import { Palette } from '../../../../products/maka/workbench/app/Palette';
import type {
  CommandEntry,
  ComposerCommand,
} from '../../../../products/maka/workbench/app/composerCommands';
import { matchComposerCommand } from '../../../../products/maka/workbench/app/composerCommands';
import { promptTemplates } from '../../../../products/maka/workbench/app/promptTemplates';
import { qualifiedSessionFromLink } from '../../../../products/maka/workbench/app/skillTokenText';
import {
  dispatchPinnedPromptTemplate,
  insertPromptTemplateDraft,
  pinnedPromptTemplates,
  type PromptTemplate,
} from '../../../../products/maka/workbench/app/promptTemplatesCore';
import { WorkspacePicker } from '../../../../products/maka/workbench/app/WorkspacePicker';
import {
  ProjectRemoveDialog,
  ProjectRenameDialog,
} from '../../../../products/maka/workbench/app/ProjectActions';
import { ProjectRestoreDialog } from '../../../../products/maka/workbench/app/ProjectRestoreDialog';
import {
  archiveProject,
  createProjectRegistrationController,
  listActiveGroupSessions,
  type SidebarProjectRemoveTarget,
} from '../../../../products/maka/workbench/app/projectRegistration';
import {
  RecentWorkspaces,
  type RecentWorkspace,
} from '../../../../products/maka/workbench/app/RecentWorkspaces';
import { ModelSelect } from '../../../../products/maka/workbench/app/ModelSelect';
import { RoleSelect } from '../../../../products/maka/workbench/app/RoleSelect';
import { goalRejection } from '../../../../products/maka/workbench/app/sessionGoal';
import { AppliedRoleDialog } from '../../../../products/maka/workbench/app/AppliedRoleDetails';
import {
  rememberUsedRole,
  stageRoleNavigation,
  type RoleSummary,
} from '../../../../products/maka/workbench/app/roleSettingsState';
import { GoalDialog } from '../../../../products/maka/workbench/app/GoalDialog';
import { CompactDialog } from '../../../../products/maka/workbench/app/CompactDialog';
import type {
  ModelBackend,
  ModelDetails,
} from '../../../../products/maka/workbench/app/modelSelection';
import {
  InteractionComposer,
  interactionOutcomeSummary,
} from '../../../../products/maka/workbench/app/InteractionComposer';
import { ProjectMcp } from '../../../../products/maka/workbench/app/ProjectMcpConsent';
import type { AttachmentFilePreview } from '../../../../products/maka/workbench/app/Attachments';
import type { ImagePreview } from '../../../../products/maka/workbench/app/ImageThumbnail';
import {
  ImageViewer,
  type GalleryImage,
  type ResolvedGalleryImage,
} from '../../../../products/maka/workbench/app/ImageViewer';
import { diskFileActions } from '../../../../products/maka/workbench/app/fileActions';
import { isRasterImagePath } from '../../../../products/maka/workbench/app/stage/imagePreviewCore';
import {
  externalBasename,
  filePathKey,
  isExternalFilePath,
  isWorkspacePath,
} from '../../../../products/maka/workbench/app/workspaceFileState';
import {
  createBrowsing,
  type Browsing,
  type BrowserWorkspace,
} from '../../../../products/maka/workbench/app/browsing';
import {
  type AuthoritativeSessionOptions,
  findKnownSession,
  type OptimisticMarkRead,
} from '../../../../products/maka/workbench/app/catalogStatus';
import {
  browserOrder,
  desktopSidebarGroups,
  mergeGroupedSessions,
  mergeUnreadSessions,
  selectBubbledChildren,
} from '../../../../products/maka/workbench/app/conversationGroups';
import { workspaceSessions } from '../../../../products/maka/workbench/app/sessionNesting';
import { sidebarPreferences } from '../../../../products/maka/workbench/app/sidebarPreferences';
import { Automations } from '../../../../products/maka/workbench/app/Automations';
import {
  BakaCapsule,
  bakaCapsuleLayout,
} from '../../../../products/maka/workbench/app/BakaCapsule';
import { ComputerSwitcher } from '../../../../products/maka/workbench/app/ComputerFilterPopover';
import {
  canDockPreview,
  isCompactViewport,
} from '../../../../products/maka/workbench/app/Workbench';
import {
  WorkspaceBrowser,
  type ChatDropTarget,
  type WorkspaceBrowserProps,
} from '../../../../products/maka/workbench/app/WorkspaceBrowser';
import { needsStandaloneBakaSelfCatalog } from '../../../../products/maka/workbench/app/bakaAvatarState';
import { createBakaWorkers } from '../../../../products/maka/workbench/app/bakaWorkers';
import { BakaReply } from '../../../../products/maka/workbench/app/BakaReply';
import { MessageRow } from '../../../../products/maka/workbench/app/MessageRow';
import {
  HistoryRows,
  mergeHistoryPage,
  historyTurnKey,
  roomOnlyTurns,
  type Row,
} from '../../../../products/maka/workbench/app/history';
import {
  orderProcessRows,
  projectProcessGroups,
} from '../../../../products/maka/workbench/app/processGroups';
import { createBakaTranscript } from '../../../../products/maka/workbench/app/bakaTranscript';
import {
  activeWorkers,
  bakaChatHidesRow,
  isVisibleBakaMessage,
} from '../../../../products/maka/workbench/app/bakaTranscriptCore';
import { BakaComposerActions } from '../../../../products/maka/workbench/app/BakaComposerActions';
import {
  deriveBakaWorkerPills,
  shouldShowBakaWorkerPillsForMode,
  type BakaWorkerPillItem,
} from '../../../../products/maka/workbench/app/bakaWorkerPillsCore';
import { composerToolbar } from '../../../../products/maka/workbench/app/composerToolbar';
import {
  bakaChoiceItemKey,
  createBakaChoiceDispatcher,
  type BakaOpenChoiceLike,
} from '../../../../products/maka/workbench/app/bakaChoicesCore';
import { createScopedCatalog } from '../../../../products/maka/workbench/app/scopedCatalog';
import { appUpdater } from '../../../../products/maka/workbench/app/appUpdater';
import {
  applicationMenu,
  stageShortcut,
  floatingSidebarDialogTop,
  ownTitleBar,
  tryRouteRootCreation,
} from '../../../../products/maka/workbench/app/chrome';
import {
  performSessionAction,
  sessionActionTarget,
  showArchiveUndo,
  type SessionAction,
} from '../../../../products/maka/workbench/app/sessionLifecycle';
import {
  createTerminalInterrupt,
  TerminalInterrupt,
} from '../../../../products/maka/workbench/app/TerminalInterrupt';
import { viewRuntimeContext } from '../../../../products/maka/workbench/app/plugins/viewContext';
import {
  capabilityHintsAllowed,
  sharedCapabilityHintStore,
} from '../../../../products/maka/workbench/app/composerCapabilityHints';
import {
  ensurePredictionPreferences,
  observePredictionPreferences,
  predictionPreferences,
  subscribePredictionPreferences,
} from '../../../../products/maka/workbench/app/messagePrediction';
import { projectComposerAttachments } from '../../../../products/maka/workbench/app/composerSession';
import { watchBakaHead } from '../../../../products/maka/workbench/app/bakaNotificationHead';
import {
  resolveKnownSessionKind,
  resolveSessionWindowTitle,
} from '../../../../products/maka/workbench/app/notificationActivation';
import {
  collectUnread,
  runWithConcurrency,
  watchNotifications,
  type BakaHead,
  type UnreadSummary,
} from '../../../../products/maka/workbench/app/notifications';

type OverlayTarget = {
  sessionId: string | null;
} & (
  | { kind: 'commands' | 'sessions' }
  | { kind: 'workspaces'; purpose?: 'workspace' | 'project' }
  | { kind: 'change-workspace'; sessionId: string; revision: number }
  | { kind: 'restore_project'; project: AgentProject; location: AgentProjectLocation }
  | { kind: 'rename_project'; project: AgentProject }
  | {
      kind: 'remove_project';
      target: SidebarProjectRemoveTarget;
      initialSessions?: readonly AgentSession[];
    }
  // `within`: the search starts in the open conversation only.
  | { kind: 'search'; within?: boolean; initialQuery?: string }
  | { kind: 'models'; focusOnClose?: 'composer' }
  | { kind: 'settings'; model?: ModelSelection; page?: string }
  | {
      kind: 'goal';
      objective?: string;
      goal: import('../../../../packages/plugin-sdk/src/composer-view.js').ComposerGoal;
    }
  | { kind: 'compact'; owner: ConversationHandle; prompt?: string }
  | {
      kind: 'role';
      role: NonNullable<AgentSession['appliedRole']>;
      backend?: AgentSession['backend'];
    }
);
type Overlay = OverlayTarget & { instance: number };
type WorkspaceChange = Pick<
  Extract<Overlay, { kind: 'change-workspace' }>,
  'sessionId' | 'revision'
>;
function unavailableSession(reason: unknown): boolean {
  return (
    reason === 'agent_session_unavailable' ||
    (reason instanceof Error && reason.message === 'agent_session_unavailable')
  );
}
type ActionContext = { instance: number | null; sessionId: string | null };
type PendingFile = {
  id: string;
  name: string;
  bytes: number;
  imageUri: string | null;
  file: StagedFile;
};
const sandboxModeOfAccess = {
  read_only: 'read-only',
  workspace_write: 'workspace-write',
  danger_full_access: 'danger-full-access',
} as const satisfies Record<
  AgentWorkspaceAccess,
  SettingsAssistantPreferences['defaultSandboxMode']
>;
const accessOfSandboxMode = {
  'read-only': 'read_only',
  'workspace-write': 'workspace_write',
  'danger-full-access': 'danger_full_access',
} as const satisfies Record<
  SettingsAssistantPreferences['defaultSandboxMode'],
  AgentWorkspaceAccess
>;
function isExternalBackend(backend: ModelBackend | null | undefined): boolean {
  return (
    backend?.kind === 'executor' &&
    backend.selection.executor === 'external' &&
    Boolean(backend.selection.settings.runtime)
  );
}

type PendingDraft = {
  workspace: BrowserWorkspace;
  workspaceLabel: string;
  text: string;
  role: RoleSummary | null;
  backend: ModelBackend | null;
  backendLabel: string | null;
  rememberedModel: boolean;
  access: AgentWorkspaceAccess | null;
  requests: boolean | null;
  hostCapabilities: HostCapabilities;
  modelChosen: boolean;
  files: PendingFile[];
  target: DraftTarget;
  revision: number;
};
type SubmissionAttempt = { slot: Signal<PendingDraft | null> };
type Submission =
  | { kind: 'idle' }
  | { kind: 'preparing'; attempt: SubmissionAttempt }
  | {
      kind: 'handing_off';
      attempt: SubmissionAttempt;
      sessionId: string;
      task: 'pending' | 'settled';
    }
  | { kind: 'finishing'; attempt: SubmissionAttempt };
export type ConversationWindow = {
  workspace: Signal<WorkspaceViewHandle | null>;
  forwardTarget: ForwardDestinations['target'];
  fileDropTarget(sessionId: string): WorkspaceFileDropTarget | null;
  /** The conversations on screen that take a reference to another one. */
  chatDropTargets(): readonly ChatDropTarget[];
  sessions(): readonly string[];
  sideViewing(id: string): boolean;
  selectionAskMode?(id: string): SelectionAskMode;
  command(id: string): void;
  prompt?(
    sessionId: string,
    input: {
      text?: string;
      quotes?: QuoteRef[];
      files?: readonly {
        readonly name: string;
        readonly mime: string;
        readonly data: Uint8Array;
      }[];
      mode: 'insert' | 'send';
    },
  ): boolean;
};

// A pane opened beside the main one shares its catalog read and leaves the
// window title, notifications, menu and app-wide shortcuts to the main pane.
let nextConversationToastOwner = 1;

export function createConversationUi(
  context: UiContext<UiHost, JSX.Element>,
  host: Host,
  window: ConversationWindow,
  side?: { browsing: Browsing; bakaSession?: ReturnType<typeof signal<string | null | undefined>> },
) {
  const runtime = context.runtime;
  const shell = signal<ConversationShell | null>(null);
  const navigationShell = signal<ConversationShell | null>(null);
  const bind = (next: ConversationShell) => {
    if (shell() !== next) shell.set(next);
  };
  const browsing = side?.browsing ?? createBrowsing(host, 'agent', { sessionGroups: true });
  const foreground = createWindowForeground();
  const selected = () => shell()?.sessionId() ?? null;
  const overlay = signal<Overlay | null>(null);
  const paneVisible = () => {
    const surface = shell();
    return overlay() === null && (surface?.paneVisible?.() ?? surface?.visible() ?? false);
  };
  const viewing = (id: string) => selected() === id && paneVisible() && foreground();
  const reloading = () => runtime.reloading() || (shell()?.blocked() ?? false);
  const workspace = window.workspace;
  const requireWorkspace = () => {
    const current = workspace();
    if (!current) throw new UiError('Workspace preview is unavailable.');
    return current;
  };
  const resources = {
    shown: () => workspace()?.shown() ?? false,
    filesOpen: (sessionId: string) => workspace()?.filesOpen?.(sessionId) ?? false,
    fullscreen: () => workspace()?.fullscreen?.() ?? false,
    setFullscreen: (value: boolean) => workspace()?.setFullscreen?.(value),
    hide: () => workspace()?.hide(),
    openFiles: (target: { sessionId: string }) => workspace()?.openFiles(target),
    toggleFiles: (target: { sessionId: string }) =>
      workspace()?.toggleFiles ? workspace()!.toggleFiles!(target) : workspace()?.openFiles(target),
    openChanges: (target: { sessionId: string; worktreePath?: string | null }) =>
      workspace()?.openChanges ? workspace()!.openChanges!(target) : workspace()?.openFiles(target),
    toggleStage: (target: { sessionId: string }) =>
      workspace()?.toggleStage ? workspace()!.toggleStage!(target) : workspace()?.openFiles(target),
    openLaunchpad: (target: { sessionId: string }) => workspace()?.openLaunchpad?.(target),
    openPullRequest: (target: WorkspacePullRequestTarget) => workspace()?.openPullRequest?.(target),
    activeWorktree: (sessionId: string) => workspace()?.activeWorktree?.(sessionId) ?? null,
    selectWorktree: (target: { sessionId: string; worktreePath: string | null }) =>
      workspace()?.selectWorktree?.(target),
    sources: (sessionId: string) => workspace()?.sources?.(sessionId) ?? [],
    attachOpener: (sessionId: string, node: { focus(): void }) =>
      workspace()?.attachOpener(sessionId, node),
    focused: () => workspace()?.focused() ?? false,
  };
  const sidebarExpanded = Object.assign(() => shell()?.sidebarShown() ?? false, {
    set(expanded: boolean) {
      if (expanded) shell()?.showSidebar();
      else shell()?.hideSidebar();
    },
  });
  const browserFocus = signal(false);
  const error = createFileAccessError();
  const status = createTransientText();
  const switching = signal(false);
  const activeControls = signal<ReadonlySet<string>>(new Set());
  const busy = () => activeControls().size > 0;

  const controls = signal<any[]>([]);
  const controlsKnown = signal(false);
  const recovering = signal(false);
  const recoveredFork = signal<{ id: string; title: string } | null>(null);
  // Shown once, in the fork just opened from a conversation action, until the
  // user leaves it: the switch is otherwise silent and the titles look alike.
  const forkNotice = signal<{
    id: string;
    source: string;
    title: string;
  } | null>(null);
  const handles = signal<ReadonlyMap<string, ConversationHandle>>(new Map());
  const handle = computed<ConversationHandle | null>(() => {
    const id = selected();
    return id === null ? null : (handles().get(id) ?? null);
  });
  const historyCache = createSessionHistoryCache<CachedHistoryPage>();
  const hotPool = signal<HotSessionPool>(EMPTY_HOT_POOL);
  const readySessions = new Set<string>();
  const revealState = signal<SessionRevealState>(INITIAL_REVEAL_STATE);
  const poolLimit = signal(hotSessionPoolLimit(platform.idiom, side !== undefined));
  const seenCatalogRevisions = new Map<string, number>();
  let revealGraceTimer: ReturnType<typeof setTimeout> | undefined;
  const clearRevealGrace = () => {
    if (revealGraceTimer !== undefined) {
      clearTimeout(revealGraceTimer);
      revealGraceTimer = undefined;
    }
  };
  const evictMountedSession = (sessionId: string) => {
    readySessions.delete(sessionId);
    seenCatalogRevisions.delete(sessionId);
    historyCache.invalidate(sessionId);
    hotPool.set(evictHotSession(untracked(hotPool), sessionId));
    const prevReveal = untracked(revealState);
    const nextReveal = evictRevealSession(prevReveal, sessionId);
    if (nextReveal !== prevReveal) {
      clearRevealGrace();
      revealState.set(nextReveal);
    }
  };
  const markSessionVisualReady = (sessionId: string) => {
    if (!alive) return;
    readySessions.add(sessionId);
    const prev = untracked(revealState);
    const next = markRevealReady(prev, sessionId);
    if (next !== prev) {
      clearRevealGrace();
      revealState.set(next);
    }
  };
  effect(() => {
    const nextId = selected();
    const limit = poolLimit();
    const prevReveal = untracked(revealState);
    const currentHandles = untracked(handles);
    const prevPresentedEmpty =
      prevReveal.presented !== null
        ? (currentHandles.get(prevReveal.presented)?.empty() ?? true)
        : true;
    const canHoldPrevious =
      limit > 1 &&
      nextId !== null &&
      !prefills.has(nextId) &&
      pendingReveal?.sessionId !== nextId &&
      prevReveal.presented !== null &&
      !prevPresentedEmpty &&
      untracked(hotPool).mounted.includes(prevReveal.presented);
    const nextReady = nextId !== null && readySessions.has(nextId);
    const nextReveal = selectRevealSession(prevReveal, nextId, nextReady, canHoldPrevious);
    revealState.set(nextReveal);
    const pinnedIds = new Set<string>();
    if (nextId !== null) pinnedIds.add(nextId);
    if (nextReveal.presented !== null) pinnedIds.add(nextReveal.presented);
    const protectedIds = new Set<string>();
    for (const [id, owner] of currentHandles) {
      if (untracked(owner.run) !== null) protectedIds.add(id);
    }
    const { pool: nextPool, evicted } = touchHotSession(
      untracked(hotPool),
      nextId,
      limit,
      protectedIds,
      pinnedIds,
    );
    for (const dropped of evicted) readySessions.delete(dropped);
    hotPool.set(nextPool);
    clearRevealGrace();
    if (nextId !== null && nextReveal.presented !== nextId) {
      revealGraceTimer = setTimeout(() => {
        revealGraceTimer = undefined;
        if (!alive) return;
        const current = untracked(revealState);
        const expired = expireRevealGrace(current, nextId);
        if (expired !== current) revealState.set(expired);
      }, REVEAL_GRACE_MS);
    }
  });
  effect(() => {
    if (connectionLost()) historyCache.clear();
  });
  effect(() => {
    const catalog = browsing.sessions();
    if (catalog.length === 0) return;
    const live = new Map(catalog.map((session) => [session.id, session]));
    for (const id of seenCatalogRevisions.keys()) {
      if (!live.has(id)) seenCatalogRevisions.delete(id);
    }
    for (const session of catalog) {
      const prevRevision = seenCatalogRevisions.get(session.id);
      if (prevRevision !== undefined && session.revision > prevRevision) {
        historyCache.invalidate(session.id);
      }
      seenCatalogRevisions.set(session.id, session.revision);
    }
    const activeId = untracked(selected);
    const mounted = untracked(hotPool).mounted;
    if (mounted.length === 0) return;
    for (const id of mounted) {
      if (id === activeId) continue;
      const session = live.get(id);
      if (session?.archived) evictMountedSession(id);
    }
  });
  cleanup(() => {
    clearRevealGrace();
    readySessions.clear();
    seenCatalogRevisions.clear();
    historyCache.clear();
  });
  const prefetchSession = (sessionId: string) => {
    if (!alive || connectionLost() || reloading()) return;
    if (sessionId === untracked(selected)) return;
    if (untracked(hotPool).mounted.includes(sessionId)) return;
    void loadConversationReadingPosition(sessionId).catch(() => {});
    const peeked = peekConversationReadingPosition(sessionId);
    if (peeked && !peeked.nearTail) return;
    const view =
      platform.idiom === 'terminal' || peeked?.reading === 'trajectory' ? 'conversation' : 'chat';
    void historyCache
      .prefetch(
        sessionId,
        view,
        async () => {
          const page = await host.query('agent', 'history', {
            sessionId,
            through: null,
            position: { kind: 'tail' },
            includeThinking: true,
            view,
          });
          if (page.kind !== 'ready' || page.through === null)
            throw new Error('Expected conversation history.');
          return { ...page, through: page.through };
        },
        (page) => {
          let chars = 0;
          for (const chunk of page.chunks) chars += chunk.text.length;
          return chars;
        },
      )
      .catch((reason) => console.warn('Conversation history prefetch failed:', reason));
  };
  const selectedCatalogRevision = computed(
    () => browsing.sessions().find((session) => session.id === selected())?.revision,
  );
  effect(() => {
    const owner = handle();
    const revision = selectedCatalogRevision();
    const activeId = selected();
    if (
      owner &&
      owner.sessionId === activeId &&
      revision !== undefined &&
      owner.sessionRevision() > 0 &&
      revision > owner.sessionRevision()
    ) {
      if (activeId !== null) historyCache.invalidate(activeId);
      untracked(() => void owner.refresh().catch(report));
    }
  });
  const navigationFleet = signal<WorkspaceBrowserProps['fleet']>(undefined);
  const effectiveFleet = () =>
    navigationFleet() ?? (shell()?.fleet as WorkspaceBrowserProps['fleet']);
  const panelWork = () => {
    const work = effectiveFleet()?.bakaWorkbench;
    return !side && work?.enabled() && work.isBakaSelected() && work.managerRootId() === host.rootId
      ? work
      : undefined;
  };
  const stagePanel = computed(() => {
    const panel = panelWork()?.panel;
    if (!panel) return;
    return {
      hidden: () => panel.page() !== 'stage',
      reveal: () => panel.select('stage'),
      close() {
        if (panel.current() === 'stage') panel.dismiss();
      },
      run: panel.navigate,
    };
  });
  const taskDraft = computed(() => {
    const fleet = effectiveFleet();
    return !side && fleet?.bakaWorkbench?.draftRootId() === host.rootId;
  });
  const draftSlot = (kind: 'chat' | 'task') => {
    const slot = signal<PendingDraft | null>(
      !side && platform.idiom !== 'terminal'
        ? takePendingDraft<PendingDraft>(host.rootId, kind)
        : null,
    );
    cleanup(() => {
      const current = slot();
      if (!current) return;
      if (!side && platform.idiom !== 'terminal' && hasPendingDraftEdits(current)) {
        stashPendingDraft(host.rootId, current, kind);
      } else {
        for (const file of current.files) file.file.dispose();
      }
    });
    return slot;
  };
  const chat = draftSlot('chat');
  const task = draftSlot('task');
  const pendingSlot = () => (taskDraft() ? task : chat);
  const pending = computed(() => pendingSlot()());
  const taskIssue = computed(() => {
    if (!taskDraft()) return null;
    const work = effectiveFleet()!.bakaWorkbench!;
    const manager = task()?.target?.managerRootId ?? work.managerRootId();
    const computer = work.computerName(manager);
    if (!work.online(manager)) return tr('{computer} is offline', { computer });
    if (manager !== work.managerRootId())
      return tr('Return to Baka on {computer} to send this task.', {
        computer,
      });
    if (!work.canManageTasks() || !work.online(host.rootId))
      return tr('The computer is unavailable.');
    return null;
  });
  const updatePending = (patch: Partial<Omit<PendingDraft, 'revision'>>) => {
    const current = pending();
    if (current) pendingSlot().set({ ...current, ...patch, revision: current.revision + 1 });
  };
  const replacePending = (next: PendingDraft | null) => {
    const previous = pending();
    pendingSlot().set(next);
    for (const file of previous?.files ?? []) file.file.dispose();
  };
  const recentWorkspaces = signal<RecentWorkspace[]>([]);
  const recentKnown = signal(platform.idiom === 'terminal' || !!side);
  type HomeDirectoryState =
    | { readonly kind: 'idle' }
    | { readonly kind: 'resolved'; readonly path: string | null }
    | { readonly kind: 'failed' };
  const homeDirectory = signal<HomeDirectoryState>(
    side ? { kind: 'resolved', path: null } : { kind: 'idle' },
  );
  let homeLoad: Promise<string | null> | null = null;
  const ensureHomeWorkspacePath = async (): Promise<string | null> => {
    const current = homeDirectory();
    if (current.kind === 'resolved') return current.path;
    if (!homeLoad) {
      homeLoad = resolveHostHomeDirectory((endpoint, method, input) =>
        host.query(endpoint, method, input),
      )
        .then((path) => {
          if (alive) homeDirectory.set({ kind: 'resolved', path });
          return path;
        })
        .catch(() => {
          if (alive) homeDirectory.set({ kind: 'failed' });
          return null;
        })
        .finally(() => {
          homeLoad = null;
        });
    }
    return homeLoad;
  };
  const workspaceReady = signal(false);
  const workspaceError = createText();
  const recentOpen = signal(false);
  let recentWrite = Promise.resolve();
  const setRecentWorkspace = (path: string) => {
    // Keep this window's writes and their full-list receipts in user-action order.
    const write = recentWrite.then(async () => {
      const recent = (await host.setRecentWorkspace(path)) as RecentWorkspace[];
      if (!alive) return;
      recentWorkspaces.set(recent);
      recentKnown.set(true);
    });
    recentWrite = write.catch(() => {});
    return write;
  };
  const rememberWorkspace = (workspace: BrowserWorkspace, path: string) => {
    if (platform.idiom === 'terminal' || side || !path || workspace.kind === 'session') return;
    void setRecentWorkspace(path).catch(report);
  };
  let recentModelWrite = Promise.resolve();
  const rememberModel = (backend: ModelBackend, label: string | null) => {
    if (platform.idiom === 'terminal') return;
    const model: RecentModel = label ? { backend, label } : { backend };
    const write = recentModelWrite.then(async () => {
      await host.setRecentModel(model);
    });
    recentModelWrite = write.catch(() => {});
    void write.catch(report);
  };
  const readRecentModel = async (): Promise<
    { kind: 'ready'; model: RecentModel | null } | { kind: 'error' }
  > => {
    await recentModelWrite;
    try {
      return { kind: 'ready', model: await host.recentModel() };
    } catch (reason) {
      report(reason);
      return { kind: 'error' };
    }
  };
  const pendingWorkspace = computed(() => pending()?.workspace ?? null);
  const pendingWorkspaceLabel = computed(() => pending()?.workspaceLabel ?? '');
  const pendingText = computed(() => pending()?.text ?? '');
  const submission = signal<Submission>({ kind: 'idle' });
  const pendingSending = computed(() => {
    const current = submission();
    return (
      current.kind === 'preparing' ||
      current.kind === 'finishing' ||
      (current.kind === 'handing_off' && current.task === 'pending')
    );
  });
  const pendingFiles = computed(() => pending()?.files ?? []);
  const pendingIntake = signal<Promise<void> | null>(null);
  const pendingFileBusy = () => pendingIntake() !== null;
  const pendingPicker = signal(false);
  const pendingAccess = computed(() => pending()?.access ?? null);
  const defaultAccess = signal<AgentWorkspaceAccess | null>(null);
  // Reads and writes of the Host default run in order, so an earlier read
  // never replaces a later choice.
  let defaultAccessTask = Promise.resolve();
  const readFreshPreferences = async () => {
    const value = (await host.query(
      'settings',
      'assistantPreferences',
      {},
    )) as SettingsAssistantPreferences;
    if (alive) {
      promptTemplates.observe(value, host.rootId);
      if (value?.predictions) observePredictionPreferences(value, host.rootId);
    }
    return value;
  };
  const preferences = async () => {
    const value = await ensurePredictionPreferences(
      () =>
        host.query('settings', 'assistantPreferences', {}) as Promise<SettingsAssistantPreferences>,
      host.rootId,
    );
    if (alive) promptTemplates.observe(value, host.rootId);
    return value;
  };
  const refreshDefaultAccess = () => {
    defaultAccessTask = defaultAccessTask.then(async () => {
      try {
        const value = await preferences();
        if (alive) defaultAccess.set(accessOfSandboxMode[value.defaultSandboxMode]);
      } catch (reason) {
        report(reason);
      }
    });
  };
  const hintStore = sharedCapabilityHintStore(Storage);
  const hintStoreVersion = signal(0);
  cleanup(hintStore.subscribe(() => hintStoreVersion.set(hintStoreVersion() + 1)));
  const predictionPrefsVersion = signal(0);
  cleanup(
    subscribePredictionPreferences(
      () => predictionPrefsVersion.set(predictionPrefsVersion() + 1),
      host.rootId,
    ),
  );
  effect(() => {
    predictionPrefsVersion();
    if (
      !alive ||
      selected() !== null ||
      pendingWorkspace() === null ||
      predictionPreferences(host.rootId) !== null
    )
      return;
    void preferences().catch(report);
  });
  // What the draft shows is what its conversation gets: submission applies it
  // even when the Host default changed after it was read.
  const draftAccess = () => pendingAccess() ?? defaultAccess();
  // The composer's choice also becomes the Host default for later conversations.
  const rememberDefaultAccess = (access: AgentWorkspaceAccess) => {
    defaultAccess.set(access);
    defaultAccessTask = defaultAccessTask.then(async () => {
      try {
        const current = await readFreshPreferences();
        const mode = sandboxModeOfAccess[access];
        if (current.defaultSandboxMode === mode) return;
        const result = settingsValue(
          (
            await host.settingsMutation('settings', 'updateAssistantPreferences', {
              expectedRevision: current.revision,
              mutation: { kind: 'default_sandbox', mode },
            })
          ).reply,
        ) as SettingsPreferencesUpdated;
        if (result.kind !== 'committed')
          throw new UiError('The default sandbox setting could not be saved.');
      } catch (reason) {
        report(reason);
        refreshDefaultAccess();
      }
    });
  };
  const pendingRole = computed(() => pending()?.role ?? null);
  const pendingRequests = computed(() => pending()?.requests ?? null);
  const pendingBackend = computed(() => pending()?.backend ?? null);
  const pendingHostCapabilities = computed(() => pending()?.hostCapabilities);
  const draftHost = computed(() =>
    draftHostPermissions(
      isExternalBackend(pendingBackend()) ? 'danger_full_access' : draftAccess(),
      pendingRole(),
      isExternalBackend(pendingBackend()) ? {} : (pendingHostCapabilities() ?? {}),
    ),
  );
  const pendingBackendLabel = computed(() => pending()?.backendLabel ?? null);
  const pendingModelChosen = computed(() => pending()?.modelChosen ?? false);
  const pendingModelDetails = signal<ModelDetails>({
    kind: 'unavailable',
    message: uiMessage('Choose a model.'),
  });
  const pendingModelInstance = signal<number | null>(null);
  const pendingCreated = (slot = pendingSlot()) => {
    const target = slot()?.target;
    return target?.kind === 'session' ? target.sessionId : null;
  };
  const pendingCreateUncertain = () => pending()?.target?.kind === 'creating';
  const pendingHandoff = computed(() => {
    const current = submission();
    return current.kind === 'handing_off' ? current.sessionId : null;
  });
  const currentSubmission = (attempt: SubmissionAttempt) => {
    const current = submission();
    return alive && current.kind !== 'idle' && current.attempt === attempt ? current : null;
  };
  const settleSubmission = (attempt: SubmissionAttempt) => {
    const current = currentSubmission(attempt);
    if (!current) return;
    submission.set(
      current.kind === 'handing_off' ? { ...current, task: 'settled' } : { kind: 'idle' },
    );
  };
  let pendingModelGeneration = 0;
  const pendingDraftGeneration = signal(0);
  let pendingDefaultEpoch = 0;
  let pendingDefaultRead: Promise<void> | null = null;
  effect(() => {
    if (selected() !== null) {
      pendingDefaultEpoch += 1;
      untracked(() => {
        if (pending()?.rememberedModel) updatePending({ rememberedModel: false });
      });
    }
  });
  const pendingModel = {
    sessionId: 'pending',
    backend: pendingBackend,
    modelDetails: pendingModelDetails,
    async refreshModel() {
      const backend = pendingBackend();
      const generation = ++pendingModelGeneration;
      if (!backend) {
        pendingModelDetails.set({
          kind: 'unavailable',
          message: uiMessage('Choose a model.'),
        });
        return;
      }
      const details = pendingModelDetails();
      if (details.kind !== 'ready' || !selectionForChoice(backend, details.choice)) {
        pendingModelDetails.set({ kind: 'loading', label: pendingBackendLabel() });
      }
      try {
        const result = await host.query('agent', 'model', { backend });
        if (!alive || generation !== pendingModelGeneration) return;
        if (result.kind === 'ready') {
          pendingModelDetails.set({ kind: 'ready', choice: result.choice });
          const normalized = selectionForChoice(backend, result.choice);
          if (normalized && sameBackend(pendingBackend(), backend)) {
            const patch: Partial<Omit<PendingDraft, 'revision'>> = {};
            if (!sameBackend(backend, normalized)) patch.backend = normalized;
            if (pendingBackendLabel() !== result.choice.label)
              patch.backendLabel = result.choice.label;
            if (Object.keys(patch).length > 0) updatePending(patch);
          }
          return;
        }
        if (
          !result.temporary &&
          pending()?.rememberedModel &&
          selected() === null &&
          sameBackend(pendingBackend(), backend)
        ) {
          updatePending({ backend: null, backendLabel: null, rememberedModel: false });
          pendingModelDetails.set({
            kind: 'unavailable',
            message: uiMessage('Choose a model.'),
          });
          return;
        }
        pendingModelDetails.set({
          kind: 'unavailable',
          message: uiMessage('Model unavailable: {model}.', {
            model: backendName(backend),
          }),
        });
      } catch (reason) {
        if (!alive || generation !== pendingModelGeneration) return;
        pendingModelDetails.set({
          kind: 'unavailable',
          message: errorText(reason, 'Could not load models.'),
        });
      }
    },
  };
  const loadPendingDefaultModel = () => {
    const generation = ++pendingDefaultEpoch;
    const canApplyDefault = () =>
      alive &&
      selected() === null &&
      pendingDefaultEpoch === generation &&
      pendingWorkspace() !== null &&
      !pendingBackend() &&
      !pendingModelChosen();
    pendingDefaultRead = (async () => {
      const saved = await readRecentModel();
      if (!canApplyDefault() || saved.kind !== 'ready') return;
      if (saved.model) {
        updatePending({
          backend: saved.model.backend,
          backendLabel: saved.model.label ?? null,
          rememberedModel: true,
        });
        void pendingModel.refreshModel();
        return;
      }
      const page = await host.query('settings', 'connections', { kind: 'start' });
      if (!canApplyDefault() || page.kind !== 'ready' || !page.defaultTarget) return;
      updatePending({
        backend: { kind: 'model', ...page.defaultTarget, thinkingLevel: null },
        backendLabel: null,
        rememberedModel: false,
      });
      await pendingModel.refreshModel();
    })().catch(report);
  };
  effect(() => {
    const slot = pendingSlot();
    untracked(() => {
      pendingDefaultEpoch++;
      pendingModelGeneration++;
      if (!slot()) return;
      refreshDefaultAccess();
      if (pendingBackend()) void pendingModel.refreshModel();
      else loadPendingDefaultModel();
    });
  });
  let dropFiles: ((event: { uris: string[] }) => void) | null = null;
  const fileDragging = signal(false);
  const composerEditor = signal<ComposerFocusHandle | null>(null);
  const composerEditorOwner = signal<string | null>(null);
  let focusStageDraft: (() => void) | null = null;
  const cachedComposerSession = createStableProjectionCache((owner: ConversationHandle) =>
    projectComposerSession(
      owner,
      host,
      () => shell()?.roomDirectory,
      () => bakaSession() ?? null,
    ),
  );
  const composerSession = computed(() => cachedComposerSession(handle()));
  const presentedComposerSession = computed(() =>
    cachedComposerSession(
      resolvePresentedHandle(revealState(), selected(), poolLimit(), handles()),
    ),
  );
  const pendingFocusSessionId = signal<string | null>(null);
  const focusSelectedSession = (id: string) => {
    if (
      (poolLimit() > 1 && untracked(revealState).presented !== id) ||
      (compactInput === undefined && untracked(composerEditorOwner) !== id)
    ) {
      pendingFocusSessionId.set(id);
      return;
    }
    const owner = untracked(handles).get(id);
    if (owner) {
      pendingFocusSessionId.set(null);
      owner.focus();
    } else {
      pendingFocusSessionId.set(id);
    }
  };
  effect(() => {
    const target = pendingFocusSessionId();
    if (target === null) return;
    if (selected() !== target || overlay() !== null || automationsOpen() || !paneVisible()) {
      pendingFocusSessionId.set(null);
      return;
    }
    if (poolLimit() > 1 && revealState().presented !== target) return;
    const owner = handles().get(target);
    if (!owner) return;
    if (compactInput === undefined && composerEditorOwner() !== target) return;
    pendingFocusSessionId.set(null);
    untracked(() => owner.focus());
  });
  const holdingPrevious = () =>
    heldPreviousSession(revealState(), selected(), poolLimit()) !== null;
  // A held editor stays mounted and keeps native keyboard focus after selection moves on.
  effect(() => {
    const heldId = heldPreviousSession(revealState(), selected(), poolLimit());
    if (heldId === null) return;
    untracked(() => {
      if (composerEditorOwner() === heldId) composerEditor()?.blur?.();
    });
  });
  let compactInput: InputRef | undefined;
  const focusComposer = () => {
    if (isTouchIdiom()) return;
    (compactInput ?? composerEditor())?.focus();
  };
  const browserFocused = signal(false);
  let alive = true;
  let controlRead = 0;
  let overlayInstance = 0;
  let pendingReveal: {
    sessionId: string;
    anchor: RecallAnchor;
    current(): boolean;
    resolve(): void;
    reject(reason: unknown): void;
  } | null = null;
  cleanup(() => {
    alive = false;
    pendingReveal?.resolve();
    pendingReveal = null;
  });
  const report = (reason: unknown) => {
    if (alive) error.fail(reason, 'Could not update the conversation.');
  };
  const checkWorkspace = async () => {
    const workspace = pendingWorkspace();
    workspaceReady.set(false);
    workspaceError.set('');
    if (!workspace) return;
    try {
      if (workspace.kind === 'session') {
        // The Host resolves a session's bound directory; no path is substituted.
        await host.query('agent', 'listFiles', {
          sessionId: workspace.sessionId,
          path: null,
          after: null,
        });
      } else {
        await host.query('agent', 'directories', {
          kind: 'children',
          path: workspace.path,
          after: null,
        });
      }
      if (alive && pendingWorkspace() === workspace) workspaceReady.set(true);
    } catch (reason) {
      if (alive && pendingWorkspace() === workspace)
        workspaceError.set(
          uiMessage(
            'This folder is unavailable or cannot be opened. Choose another location or retry.',
          ),
        );
    }
  };
  effect(() => {
    const workspace = pendingWorkspace();
    if (platform.idiom !== 'terminal' && !side && workspace)
      untracked(() => {
        void checkWorkspace();
      });
  });
  effect(() => {
    pendingWorkspace();
    untracked(error.clearDenied);
  });
  let observedSession: string | null = null;
  let wasVisible = false;
  const readPendingSession = async (slot = pendingSlot()) => {
    const id = pendingCreated(slot);
    if (!id) return null;
    try {
      return await host.query('agent', 'observe', { sessionId: id });
    } catch (reason) {
      if (!unavailableSession(reason)) throw reason;
      if (pendingCreated(slot) === id) setDraftTarget(slot, null);
      return null;
    }
  };

  effect(() => {
    const next = selected();
    if (next !== observedSession) {
      observedSession = next;
      overlay.set(null);
      error.set('');
    }
    const visible = shell()?.visible() ?? false;
    const owner = handle();
    if (visible && !wasVisible && owner?.sessionId === next)
      void owner.refreshModel().catch(report);
    wasVisible = visible;
  });
  const presentInteraction = (
    original: { sessionId: string; requestId: string },
    result: AgentInteractionResult,
  ) => {
    if (!alive || selected() !== original.sessionId) return false;
    if (result.kind === 'recorded') {
      const record = result.record;
      if (
        record.execution.sessionId === original.sessionId &&
        record.requestId === original.requestId &&
        record.outcome
      ) {
        error.set('');
        status.set(interactionOutcomeSummary(record.outcome));
        return true;
      }
      report(new UiError('The Host returned a different or incomplete original request outcome.'));
    } else {
      report(
        new UiError('Answer was not accepted: {reason}. Refresh the request before trying again.', {
          reason: result.reason,
        }),
      );
    }
    return false;
  };
  const refreshControls = async () => {
    const reading = ++controlRead;
    const originals = await host.pendingControls();
    if (alive && reading === controlRead) {
      controls.set(originals);
      controlsKnown.set(true);
    }
  };
  const switchCoordinator = createSessionSwitchCoordinator({
    onActiveChange: (active) => {
      if (alive) switching.set(active);
    },
    onPreempt: () => {
      if (pendingReveal !== null) {
        const stale = pendingReveal;
        pendingReveal = null;
        stale.resolve();
      }
    },
  });
  const switchSession = async (
    id: string,
    source: ActionContext = {
      sessionId: selected(),
      instance: overlay()?.instance ?? null,
    },
    anchor?: RecallAnchor,
    options?: { preempt?: boolean },
  ): Promise<boolean> => {
    const preempt = options?.preempt ?? false;
    const current = () =>
      alive && selected() === source.sessionId && (overlay()?.instance ?? null) === source.instance;
    if (!current() || reloading() || (!preempt && switching())) return false;
    const priorFork = forkNotice();
    const owner = handle();
    const sourceOverlay = overlay();
    if (!preempt && selected() === id) {
      if (owner?.sessionId !== id) return false;
      if (priorFork && priorFork.id !== id && forkNotice()?.id === priorFork.id) {
        forkNotice.set(null);
      }
      if (anchor) await owner.reveal(anchor, current);
      return true;
    }
    return switchCoordinator.runTarget(id, async (isLatest) => {
      const stillLatest = () => alive && isLatest();
      const revealCurrent = () =>
        stillLatest() && selected() === id && (overlay() === null || overlay() === sourceOverlay);
      let armedReveal: {
        request: NonNullable<typeof pendingReveal>;
        promise: Promise<void>;
      } | null = null;
      try {
        if (anchor && handle()?.sessionId !== id) {
          let request!: NonNullable<typeof pendingReveal>;
          const promise = new Promise<void>((resolve, reject) => {
            request = {
              sessionId: id,
              anchor,
              current: revealCurrent,
              resolve,
              reject,
            };
          });
          pendingReveal = request;
          armedReveal = { request, promise };
        }
        // The create receipt can arrive before the work-item subscription.
        const submitting = submission();
        const taskHandoff =
          submitting.kind === 'handing_off' &&
          submitting.sessionId === id &&
          submitting.attempt.slot === task;
        const committed = await (taskHandoff
          ? effectiveFleet()!.bakaWorkbench!.openMember({
              rootId: host.rootId,
              sessionId: id,
              kind: 'agent',
            })
          : shell()!.openSession(id));
        if (!committed || !stillLatest()) return false;
        if (priorFork && priorFork.id !== id && forkNotice()?.id === priorFork.id) {
          forkNotice.set(null);
        }
        if (source.sessionId === null && pendingWorkspace())
          pendingDraftGeneration.set(pendingDraftGeneration() + 1);
        if (overlay() === sourceOverlay) overlay.set(null);
        status.set('');
        if (anchor) {
          if (armedReveal !== null && pendingReveal === armedReveal.request) {
            pendingReveal = null;
            const mounted = handle();
            if (mounted?.sessionId === id) {
              await mounted.reveal(anchor, revealCurrent);
            } else {
              armedReveal.request.resolve();
            }
          } else if (armedReveal !== null) {
            await armedReveal.promise;
          } else {
            const mounted = handle();
            if (mounted?.sessionId === id) {
              await mounted.reveal(anchor, revealCurrent);
            }
          }
        }
        return stillLatest() && selected() === id;
      } catch (reason) {
        if (stillLatest() && (current() || (selected() === id && overlay() === null)))
          report(reason);
        return false;
      } finally {
        if (armedReveal !== null && pendingReveal === armedReveal.request) pendingReveal = null;
      }
    });
  };
  const controlLabels: Readonly<Partial<Record<string, MessageKey>>> = {
    changeGoal: 'Update goal',
    changeSession: 'Update conversation',
    changeSessionWorkspace: 'Choose workspace',
    compact: 'Compact conversation',
    continueRun: 'Continue response',
    create: 'New conversation',
    editQueue: 'Edit queued message',
    fork: 'Fork conversation',
    markBakaRead: 'Mark conversation as read',
    respondBakaChoice: 'Submit decision',
    markRead: 'Mark conversation as read',
    metadata: 'Update conversation',
    openBaka: 'Open Baka',
    project: 'Update project',
    respond: 'Submit response',
    selectBackend: 'Change model',
    setCompactionPrompt: 'Save compaction instructions',
    setSystemPrompt: 'Save session prompt',
    stop: 'Stop response',
    trustProjectMcp: 'Update project MCP access',
    declineProjectMcp: 'Update project MCP access',
  };
  const notExecuted = (method: string) => {
    const label = controlLabels[method];
    return label
      ? new UiError('{action} did not run. Try again.', { action: uiMessage(label) })
      : new Error(`Conversation control ${method} did not run`);
  };
  const returned = (method: string, reply: any) => {
    const receipt = reply?.receipt;
    if (receipt?.kind === 'recorded' && receipt.outcome?.kind === 'unknown') {
      console.warn(`Could not confirm conversation control ${method}:`, receipt.outcome.diagnostic);
      const label = controlLabels[method];
      if (label)
        throw new UiError('Could not confirm the result of “{action}”.', {
          action: uiMessage(label),
        });
      throw new Error(`Could not confirm conversation control ${method}`);
    }
    if (receipt?.kind === 'recorded' && receipt.outcome?.kind === 'not_executed')
      throw notExecuted(method);
    if (receipt?.kind !== 'recorded' || receipt.outcome?.kind !== 'returned')
      throw new ActionPending();
    const result = receipt.outcome.result;
    if (result.kind === 'failure') throw new Error(result.diagnostic);
    return result.value;
  };
  const revisionControls = [
    'metadata',
    'changeSession',
    'changeSessionWorkspace',
    'fork',
    'setCompactionPrompt',
    'setSystemPrompt',
  ];
  const controlKey = (method: string, input: any): string => {
    const sid = input.sessionId ?? '';
    if (revisionControls.includes(method)) return `revision:${sid}`;
    if (method === 'respond') return `respond:${sid}:${input.requestId ?? ''}`;
    if (method === 'continueRun') return `continueRun:${sid}:${input.sourceRunId ?? ''}`;
    return `${method}:${sid}`;
  };
  const isControlActive = (method: string, input: any): boolean =>
    activeControls().has(controlKey(method, input));
  const isRevisionControlActive = (sessionId: string): boolean =>
    activeControls().has(`revision:${sessionId}`);
  const control: Control = async (method, input) => {
    const urgent = method === 'stop';
    if (!urgent && !controlsKnown()) throw new ActionPending();
    const originals: any[] = urgent ? await host.pendingControls() : controls();
    const unresolved = originals.find(
      (original) =>
        (original.method === method ||
          (revisionControls.includes(method) && revisionControls.includes(original.method))) &&
        original.sessionId === (input.sessionId ?? null) &&
        (method !== 'stop' || original.correlation.runId === input.runId) &&
        (method !== 'continueRun' ||
          (original.correlation.sourceRunId === input.sourceRunId &&
            original.correlation.sourceHighWater === input.sourceHighWater)) &&
        (method !== 'respond' || original.correlation.requestId === input.requestId),
    );
    const key = controlKey(method, input);
    if (unresolved || (!urgent && activeControls().has(key))) throw new ActionPending();
    const current = submission();
    const creating =
      method === 'create' && current.kind === 'preparing' ? current.attempt.slot : null;
    if (!urgent) {
      const next = new Set(activeControls());
      next.add(key);
      activeControls.set(next);
    }
    try {
      let result: any;
      if (creating) {
        const manager =
          creating === task ? effectiveFleet()!.bakaWorkbench!.managerRootId() : undefined;
        const event = await trackDraftCreation(
          creating,
          await host.beginControl(method, input),
          manager,
        );
        if (!event) throw new ActionPending();
        if (event.kind === 'not_dispatched') throw notExecuted(method);
        result = returned(method, event.reply);
      } else result = returned(method, (await host.control(method, input)).reply);
      if (method === 'respond' && result.kind === 'recorded') presentInteraction(input, result);
      return result;
    } finally {
      await refreshControls().catch((reason) => {
        controlsKnown.set(false);
        report(reason);
      });
      if (!urgent && alive) {
        const next = new Set(activeControls());
        next.delete(key);
        activeControls.set(next);
      }
    }
  };
  const prepareSession = (
    attempt: SubmissionAttempt,
    id: string | null,
    workspace: BrowserWorkspace,
    role: RoleSummary | null,
    backend: ModelBackend,
    hostCapabilities: Required<HostCapabilities>,
  ) => {
    if (attempt.slot !== pendingSlot() || taskIssue() !== null)
      throw new UiError('The computer is unavailable.');
    const work = attempt.slot === task ? effectiveFleet()!.bakaWorkbench! : null;
    return prepareDraftSession(host.rootId, id, work, async (direct) => {
      const result = await control(
        'create',
        draftCreation(tr('New conversation'), workspace, role, backend, hostCapabilities, direct),
      );
      if (result.kind !== 'created')
        throw new UiError('Conversation creation rejected: {reason}', {
          reason: result.reason ?? result.kind,
        });
      if (role) rememberUsedRole(role.slug, host.rootId);
      return result.session.id as string;
    });
  };
  const createForwardSession: ForwardDestinations['create'] = async (workspace, current) => {
    const backend = await resolveScopedCreateBackend({
      hasSettings: await host.hasService('settings'),
      recentModel: async () => {
        await recentModelWrite;
        return host.recentModel();
      },
      checkModel: (backend) => host.query('agent', 'model', { backend }),
      defaultTarget: async () => {
        const page = await host.query('settings', 'connections', { kind: 'start' });
        return page.kind === 'ready' ? (page.defaultTarget ?? null) : null;
      },
    });
    if (!alive || !current() || switching() || reloading() || pendingSending())
      throw new UiError('This conversation action is no longer current.');
    const result = await control('create', {
      title: tr('New conversation'),
      automaticTitle: true,
      labels: [],
      workspace,
      ...(backend ? { backend } : {}),
    });
    if (result.kind !== 'created')
      throw new UiError('Conversation creation rejected: {reason}', {
        reason: result.reason ?? result.kind,
      });
    return result.session;
  };
  const closeOverlay = (instance: number) => {
    if (!alive || overlay()?.instance !== instance) return false;
    if (overlay()?.kind === 'sessions') browserFocus.set(false);
    overlay.set(null);
    return true;
  };
  const closeModels = (owner: ConversationHandle, instance: number) => {
    const current = overlay();
    if (
      current?.kind !== 'models' ||
      current.sessionId !== owner.sessionId ||
      selected() !== owner.sessionId ||
      handle() !== owner ||
      !closeOverlay(instance)
    )
      return false;
    if (current.focusOnClose === 'composer') owner.focus();
    return true;
  };
  const browseSessions = async (sessionId: string | null) => {
    const stage = workspace();
    const owner = stage?.stageSessionId?.();
    const previous = overlay();
    if (owner && stage?.shown() && stage.confirmLeaveSession) {
      const current = () =>
        alive &&
        !reloading() &&
        selected() === sessionId &&
        workspace() === stage &&
        stage.stageSessionId?.() === owner &&
        overlay() === previous &&
        !!shell()?.visible();
      if (!(await stage.confirmLeaveSession(owner, current)) || !current()) return;
    }
    resources.hide();
    status.set('');
    browserFocus.set(true);
    if (previous?.kind === 'sessions') return;
    if (platform.idiom !== 'terminal' || shell()?.sidebarDocked() || isCompactViewport()) {
      overlay.set(null);
      sidebarExpanded.set(true);
      return;
    }
    overlay.set({ kind: 'sessions', sessionId, instance: ++overlayInstance });
  };
  const open = (request: OverlayTarget) => {
    const { sessionId } = request;
    if (!alive || selected() !== sessionId) return;
    const target: OverlayTarget =
      request.kind === 'models' && sessionId === null
        ? { kind: 'settings', sessionId, page: 'connections' }
        : request;
    if (target.kind === 'settings') {
      overlay.set(null);
      shell()?.openSettings(target.model, target.page);
      return;
    }
    if (!(shell()?.visible() ?? false) && !shell()?.dismissRoute()) return;
    if (target.kind === 'sessions') return void browseSessions(sessionId).catch(report);
    status.set('');
    browserFocus.set(false);
    overlay.set({ ...target, instance: ++overlayInstance });
  };
  const toggleModels = ({
    sessionId,
    instance,
  }: {
    sessionId: string;
    instance: number | null;
  }) => {
    if (!alive || selected() !== sessionId || handle()?.sessionId !== sessionId) return;
    const current = overlay();
    if (instance !== null) {
      if (current?.kind === 'models' && current.sessionId === sessionId) closeOverlay(instance);
    } else if (current?.kind !== 'models') open({ kind: 'models', sessionId });
  };
  const manageModels = ({ sessionId, instance }: { sessionId: string; instance: number }) => {
    if (
      alive &&
      selected() === sessionId &&
      handle()?.sessionId === sessionId &&
      closeOverlay(instance)
    )
      open({ kind: 'settings', sessionId, page: 'connections' });
  };
  const chooseModel = async (
    owner: ConversationHandle,
    instance: number,
    backend: ModelBackend,
    label?: string | null,
  ) => {
    if (
      !alive ||
      selected() !== owner.sessionId ||
      handle() !== owner ||
      overlay()?.instance !== instance
    )
      throw new UiError('This model selection is no longer open.');
    const rememberForRoot = owner.empty() && owner.sessionId !== bakaSession() && !side;
    const result = await control('selectBackend', {
      sessionId: owner.sessionId,
      backend,
    });
    if (result.kind !== 'committed')
      throw new UiError('Model selection rejected: {reason}', {
        reason: result.reason ?? result.kind,
      });
    if (rememberForRoot) rememberModel(backend, label ?? null);
    await owner.refresh();
  };
  const automationsView = signal<{ sessionId: string | null } | null>(null);
  const automationsOpen = () => !side && automationsView() !== null;
  let automationsLeaveGuard: ((after: () => void, onCancel?: () => void) => boolean) | null = null;
  const closeAutomations = () => {
    if (automationsView() !== null) automationsView.set(null);
  };
  const withAutomationsLeave = (after: () => void): boolean => {
    if (automationsOpen() && automationsLeaveGuard) {
      return automationsLeaveGuard(after);
    }
    after();
    return true;
  };
  const confirmAutomationsLeave = (): Promise<boolean> => {
    if (!automationsOpen() || !automationsLeaveGuard) return Promise.resolve(true);
    return new Promise<boolean>((resolve) => {
      automationsLeaveGuard!(
        () => resolve(true),
        () => resolve(false),
      );
    });
  };

  const create = async (
    workspace: BrowserWorkspace,
    expectedSessionId = selected(),
    workspaceLabel?: string,
    {
      remember = true,
      intent = 'current',
    }: { remember?: boolean; intent?: 'new-chat' | 'current' } = {},
  ) => {
    newConversationGate.cancel();
    if (!alive || selected() !== expectedSessionId) return;
    if (platform.idiom !== 'terminal') {
      if (pendingSending() || pendingFileBusy() || pendingCreateUncertain()) return;
      openingDraft.update((count) => count + 1);
      try {
        let recentWorkspace = workspace;
        let label =
          workspaceLabel ??
          (workspace.kind === 'session'
            ? (handle()?.workspace() ?? '')
            : (workspace.path.split(/[\\/]/).filter(Boolean).at(-1) ?? ''));
        if (workspace.kind === 'session') {
          const observed = await host.query('agent', 'observe', { sessionId: workspace.sessionId });
          if (!alive || selected() !== expectedSessionId) return;
          label = observed.session.workspace.path;
          if (!observed.session.workspace.worktree)
            recentWorkspace = { kind: 'directory', path: label };
        }
        const currentSlot = () => (alive && selected() === null ? pendingSlot() : null);
        let change;
        try {
          change = await changePendingWorkspace({
            intent,
            sessionId: expectedSessionId,
            workspace,
            workspaceLabel: label,
            openSession: (id) => shell()!.openSession(id),
            currentSlot,
            readPendingSession,
          });
        } catch (reason) {
          report(reason);
          return;
        }
        if (!change || change.slot !== currentSlot()) return;
        if (change.kind === 'created') {
          report(
            new UiError(
              'This conversation was already created. Finish sending it before changing workspaces.',
            ),
          );
          return;
        }
        if (change.kind === 'keep') {
          overlay.set(null);
          focusComposer();
          return;
        }
        if (change.kind === 'update-workspace') {
          if (remember) rememberWorkspace(recentWorkspace, label);
          pendingDraftGeneration.set(pendingDraftGeneration() + 1);
          pendingModelInstance.set(null);
          overlay.set(null);
          focusComposer();
          return;
        }
        replacePending({
          workspace,
          workspaceLabel: label,
          text: '',
          role: null,
          backend: null,
          backendLabel: null,
          rememberedModel: false,
          access: null,
          requests: null,
          hostCapabilities: {},
          modelChosen: false,
          files: [],
          target: null,
          revision: 0,
        });
        if (remember) rememberWorkspace(recentWorkspace, label);
        pendingDraftGeneration.set(pendingDraftGeneration() + 1);
        pendingPicker.set(false);
        pendingModelGeneration += 1;
        pendingModelDetails.set({
          kind: 'unavailable',
          message: uiMessage('Choose a model.'),
        });
        pendingModelInstance.set(null);
        refreshDefaultAccess();
        loadPendingDefaultModel();
        overlay.set(null);
        focusComposer();
        return;
      } finally {
        openingDraft.update((count) => Math.max(0, count - 1));
      }
    }
    const source = {
      sessionId: expectedSessionId,
      instance: overlay()?.instance ?? null,
    };
    try {
      error.set('');
      const result = await control('create', {
        title: tr('New conversation'),
        automaticTitle: true,
        labels: [],
        workspace,
      });
      if (!alive) return;
      if (result.kind !== 'created')
        throw new UiError('Conversation creation rejected: {reason}', {
          reason: result.reason ?? result.kind,
        });
      await switchSession(result.session.id, source);
      if (selected() === result.session.id)
        open({
          kind: 'models',
          sessionId: result.session.id,
          focusOnClose: 'composer',
        });
      await browsing.refresh();
    } catch (reason) {
      report(reason);
    }
  };
  const chooseSessionWorkspace = async (owner: ConversationHandle) => {
    if (owner.sessionId === bakaSession()) return;
    try {
      const { session } = await owner.refresh();
      if (handle() === owner && !session.archived)
        await openWorkspacePicker(owner.sessionId, {
          sessionId: owner.sessionId,
          revision: session.revision,
        });
    } catch (reason) {
      report(reason);
    }
  };
  const busyWorkspaceMessage =
    'Stop the current run and clear any queued messages before changing workspaces.';
  const changeSessionWorkspace = async (target: WorkspaceChange, path: string) => {
    const owner = handle();
    if (!alive || !owner || owner.sessionId !== target.sessionId || selected() !== target.sessionId)
      return;
    try {
      error.set('');
      const result: import('../../../../packages/plugin-sdk/src/index.js').ServiceMethods['agent']['changeSessionWorkspace']['output'] =
        await control('changeSessionWorkspace', {
          sessionId: target.sessionId,
          expectedRevision: target.revision,
          path,
        });
      if (result.kind === 'revision_conflict')
        throw new UiError('This conversation changed. Open the workspace picker again.');
      if (result.kind === 'rejected') {
        switch (result.reason) {
          case 'busy':
            throw new UiError(busyWorkspaceMessage);
          case 'workspace_unavailable':
            throw new UiError('The selected workspace is unavailable. Choose another folder.');
          default:
            throw new UiError(
              'Could not change the workspace. Reopen the conversation and try again.',
            );
        }
      }
      if (alive && handle() === owner) {
        await owner.refresh();
        await owner.refreshWorkspace();
        owner.focus();
      }
      if (alive) await browsing.refresh();
    } catch (reason) {
      if (handle() === owner) {
        if (reason instanceof UiError || reason instanceof ActionPending) report(reason);
        else {
          console.warn('Could not change workspace:', reason);
          report(
            new UiError('Could not change the workspace. Reopen the conversation and try again.'),
          );
        }
      }
    }
  };
  const pickingWorkspaceFolder = signal(false);
  const openingDraft = signal(0);
  let projectActionBusy = () => false;
  const openWorkspacePicker = async (sessionId: string | null, change?: WorkspaceChange) => {
    newConversationGate.cancel();
    if (!alive || selected() !== sessionId || pickingWorkspaceFolder() || projectActionBusy())
      return;
    if (!ownTitleBar || host.localFolderPicker === false) {
      open(change ? { kind: 'change-workspace', ...change } : { kind: 'workspaces', sessionId });
      return;
    }
    if (shell()?.connectionLost() || recovering()) return;
    if (!(shell()?.visible() ?? false) && !shell()?.dismissRoute()) return;
    status.set('');
    browserFocus.set(false);
    pickingWorkspaceFolder.set(true);
    try {
      const folderParams = host.wslDistro ? { wslDistro: host.wslDistro } : {};
      const path: string | null = await nativeShell.call('workspace.chooseFolder', folderParams, {
        timeout: 0,
      });
      if (!path || !alive || selected() !== sessionId) return;
      if (change) {
        await changeSessionWorkspace(change, path);
        return;
      }
      if (!(await confirmAutomationsLeave()) || !alive || selected() !== sessionId) return;
      closeAutomations();
      await create({ kind: 'directory', path }, sessionId, path);
    } catch (reason) {
      if (alive)
        error.set(
          errorText(
            reason,
            'This folder is unavailable or cannot be opened. Choose another location or retry.',
          ),
        );
    } finally {
      if (alive) pickingWorkspaceFolder.set(false);
    }
  };
  const newConversationGate = createNewConversationGate({
    isActive: () => alive && (shell()?.visible() ?? false),
    selected,
    currentDraft: () => chat(),
    resolvedHome: () => {
      const state = homeDirectory();
      return state.kind === 'resolved'
        ? { resolved: true, path: state.path }
        : { resolved: false, path: null };
    },
    ensureHome: ensureHomeWorkspacePath,
    async apply(action, sessionId) {
      switch (action.kind) {
        case 'resume-pending':
          if (selected() === null) {
            focusComposer();
            return;
          }
          try {
            const opened = await shell()!.openSession(null);
            if (opened && alive && selected() === null) focusComposer();
          } catch (reason) {
            report(reason);
          }
          return;
        case 'focus-pending':
          focusComposer();
          return;
        case 'directory':
          await create({ kind: 'directory', path: action.path }, sessionId, action.path, {
            remember: false,
            intent: 'current',
          });
          return;
        case 'pick-workspace':
          await openWorkspacePicker(sessionId);
          return;
      }
    },
  });
  effect(() => {
    if (!(shell()?.visible() ?? false)) newConversationGate.cancel();
  });
  const newConversation = async (
    sessionId: string | null,
    options?: { fromDraft?: boolean },
  ): Promise<void> => {
    if (!alive || selected() !== sessionId || !(shell()?.visible() ?? false)) return;
    openingDraft.update((count) => count + 1);
    try {
      if (!(await confirmAutomationsLeave())) return;
      if (!alive || selected() !== sessionId || !(shell()?.visible() ?? false)) return;
      closeAutomations();
      if (sessionId === null && taskDraft()) {
        if (!(await shell()!.openSession(null))) return;
        if (!alive || selected() !== null || taskDraft() || !(shell()?.visible() ?? false)) return;
        await newConversationGate.start(null, { fromDraft: false });
        return;
      }
      await newConversationGate.start(sessionId, options);
    } finally {
      openingDraft.update((count) => Math.max(0, count - 1));
    }
  };
  const removeSelected = async (sessionId: string) => {
    if (alive) {
      for (const slot of [chat, task]) {
        const target = slot()?.target;
        if (target?.kind === 'session' && target.sessionId === sessionId)
          setDraftTarget(slot, null);
      }
      const scope = browsing.scope();
      if (scope.kind === 'workspace' && scope.sessionId === sessionId)
        browsing.setScope({ kind: 'all' });
    }
    const surface = shell();
    if (surface?.sessionRemoved) {
      if (!(await surface.sessionRemoved(sessionId)))
        throw new UiError(
          'The conversation was deleted, but its latest draft is not saved. Return to the draft to check its status.',
        );
      evictMountedSession(sessionId);
      clearSessionReadingPosition(sessionId);
      return;
    }
    const owner = handle();
    if (!alive || selected() !== sessionId || owner?.sessionId !== sessionId) {
      evictMountedSession(sessionId);
      clearSessionReadingPosition(sessionId);
      return;
    }
    if (!(await surface!.openSession(null)))
      throw new UiError(
        'The conversation was deleted, but its latest draft is not saved. Return to the draft to check its status.',
      );
    evictMountedSession(sessionId);
    clearSessionReadingPosition(sessionId);
  };
  const prefills = new Map<
    string,
    {
      text: string;
      send: boolean;
      files?: StagedFile[];
      first?: boolean;
      quotes?: readonly QuoteRef[];
    }
  >();
  const abandonHandoff = (attempt: SubmissionAttempt, sessionId: string) => {
    const current = currentSubmission(attempt);
    if (current?.kind !== 'handing_off' || current.sessionId !== sessionId) return;
    prefills.delete(sessionId);
    submission.set({ kind: 'preparing', attempt });
  };
  const appendPendingFiles = (files: readonly StagedFile[]) => {
    updatePending({
      files: [
        ...pendingFiles(),
        ...files.map((file) => {
          const metadata = file.metadata() as {
            name: string;
            bytes: number;
          };
          return {
            id: file.id,
            name: metadata.name,
            bytes: metadata.bytes,
            imageUri: file.imageUri(),
            file,
          };
        }),
      ],
    });
  };
  const stagePending = (input: ComposerIntake, onText?: (text: string) => void) => {
    const workspace = pendingWorkspace();
    if (!workspace || pendingFileBusy() || pendingSending()) return;
    error.clearDenied();
    const intake = host
      .stageIntake(input)
      .then((staged) => {
        if (!alive || pendingWorkspace() !== workspace) {
          if (staged.kind === 'files') {
            for (const file of staged.files) file.dispose();
          }
          return;
        }
        if (staged.kind === 'text') {
          if (staged.text) onText?.(staged.text);
        } else {
          appendPendingFiles(staged.files);
        }
        pendingPicker.set(false);
        if (selected() === null && overlay() === null && (shell()?.visible() ?? false))
          focusComposer();
      })
      .catch((reason) => {
        if (alive && pendingWorkspace() === workspace)
          error.fail(reason, 'Could not attach the file.');
      })
      .finally(() => {
        if (alive) pendingIntake.set(null);
      });
    pendingIntake.set(intake);
  };
  const pickPendingFiles = () => {
    const workspace = pendingWorkspace();
    const generation = pendingDraftGeneration();
    if (!workspace || pendingFileBusy() || pendingSending()) return;
    const stillOwns = () =>
      alive &&
      selected() === null &&
      pendingWorkspace() === workspace &&
      pendingDraftGeneration() === generation;
    error.clearDenied();
    const intake = host
      .pickStagedAttachments()
      .then((picked) => {
        if (!stillOwns()) {
          if (picked.kind === 'files') {
            for (const file of picked.files) file.dispose();
          }
          return;
        }
        if (picked.kind === 'files') {
          appendPendingFiles(picked.files);
          pendingPicker.set(false);
          if (overlay() === null && (shell()?.visible() ?? false)) focusComposer();
        } else if (picked.kind === 'unsupported') {
          pendingPicker.set(true);
        } else if (overlay() === null && (shell()?.visible() ?? false)) {
          focusComposer();
        }
      })
      .catch((reason) => {
        if (stillOwns()) error.fail(reason, 'Could not attach the file.');
      })
      .finally(() => {
        if (alive) pendingIntake.set(null);
      });
    pendingIntake.set(intake);
  };
  const pendingComposer = computed(() => {
    const generation = pendingDraftGeneration();
    const workspace = pendingWorkspace();
    const owns = () =>
      alive &&
      selected() === null &&
      pendingWorkspace() === workspace &&
      pendingDraftGeneration() === generation;
    const confirmation = () => `${generation}/${pending()?.revision ?? 0}`;
    const pendingHintDismissed = signal(false);
    return {
      id: `pending/${generation}`,
      prediction: {
        current: () => {
          predictionPrefsVersion();
          hintStoreVersion();
          if (pendingHintDismissed() || !owns()) return null;
          if (!capabilityHintsAllowed(predictionPreferences(host.rootId), 'workspace')) return null;
          return hintStore.pick('workspace', `pending/${generation}`, tr);
        },
        dismiss: (sourceTurnId: string) => {
          pendingHintDismissed.set(true);
          hintStore.retire(sourceTurnId);
        },
      },
      completion: projectComposerCompletion(
        host,
        { kind: 'draft', workspace },
        () => shell()?.roomDirectory,
        () => bakaSession() ?? null,
      ),
      draft: pendingText,
      workspace: pendingWorkspaceLabel,
      backend: pendingBackend,
      modelDetails: pendingModelDetails,
      permissions: {
        id: `pending/${generation}`,
        access: () => clipAccessByRole(draftAccess(), pendingRole()),
        host: draftHost,
        selectHost: (name: keyof HostCapabilities, value: boolean) => {
          if (!owns() || pendingSending() || draftHost().hostCapabilityCeiling?.[name] === false)
            return;
          updatePending({ hostCapabilities: { ...draftHost().hostCapabilities, [name]: value } });
        },
        requestPermissions: pendingRequests,
        pending: pendingSending,
        selectAccess: (access: AgentWorkspaceAccess) => {
          if (owns() && !pendingSending() && pendingAccess() !== access) {
            const currentRole = pendingRole();
            const roleDeviated =
              currentRole !== null &&
              currentRole.permissions !== 'inherit' &&
              currentRole.permissions !== access;
            updatePending({
              access,
              ...(roleDeviated ? { role: null } : {}),
            });
            rememberDefaultAccess(access);
          }
        },
        selectRequests: (requests: boolean) => {
          if (owns() && !pendingSending() && pendingRequests() !== requests) {
            updatePending({ requests });
          }
        },
      },
      changeDraft: (text: string) => {
        if (owns() && pendingText() !== text) {
          updatePending({ text });
        }
      },
      confirmation,
      sending: pendingSending,
      ready: () =>
        taskIssue() === null && workspaceReady() && !pendingCreateUncertain() && !pendingFileBusy(),
      files: pendingFiles,
      picking: pendingPicker,
      openPicker: (open: boolean) => {
        if (!owns()) return;
        if (!open) {
          pendingPicker.set(false);
          return;
        }
        if (
          platform.os === 'web' ||
          platform.idiom === 'terminal' ||
          typeof host.pickStagedAttachments !== 'function'
        ) {
          pendingPicker.set(true);
          return;
        }
        pickPendingFiles();
      },
      removeFile: (id: string) => {
        if (!owns() || pendingSending()) return;
        const removed = pendingFiles().find((file) => file.id === id);
        if (!removed) return;
        updatePending({
          files: pendingFiles().filter((file) => file.id !== id),
        });
        removed.file.dispose();
      },
      intake(input: ComposerIntake, onText?: (text: string) => void) {
        if (owns()) stagePending(input, onText);
      },
      reportError: report,
      submit(text: string, expected?: string) {
        const workspace = pendingWorkspace();
        const role = pendingRole();
        const staged = pendingFiles();
        const files = staged.map((item) => item.file);
        const access = clipAccessByRole(draftAccess(), role);
        const requests = pendingRequests();
        const { hostCapabilities } = draftHost();
        if (
          !owns() ||
          !workspace ||
          !workspaceReady() ||
          taskIssue() !== null ||
          text !== pendingText() ||
          (expected !== undefined && expected !== confirmation()) ||
          (!text.trim() && files.length === 0) ||
          pendingSending() ||
          pendingFileBusy() ||
          pendingCreateUncertain() ||
          selected() !== null
        )
          return;
        const attempt: SubmissionAttempt = { slot: pendingSlot() };
        submission.set({ kind: 'preparing', attempt });
        void (async () => {
          try {
            error.set('');
            const requireUnchangedDraft = () => {
              if (pendingSlot() !== attempt.slot || attempt.slot()?.text !== text)
                throw new UiError(
                  'The draft changed before confirmation. Send again to confirm it.',
                );
            };
            await pendingDefaultRead;
            if (!alive || selected() !== null || pendingWorkspace() !== workspace) return;
            requireUnchangedDraft();
            const initialBackend = pendingBackend();
            if (initialBackend) {
              await pendingModel.refreshModel();
              if (!alive || selected() !== null || pendingWorkspace() !== workspace) return;
              requireUnchangedDraft();
            }
            if (!initialBackend || !pendingBackend()) {
              pendingModelInstance.set(++overlayInstance);
              return;
            }
            const details = pendingModelDetails();
            const backend =
              details.kind === 'ready'
                ? (selectionForChoice(initialBackend, details.choice) ?? initialBackend)
                : initialBackend;
            const blockedEffort =
              details.kind === 'ready' ? unsupportedThinkingLevel(backend, details.choice) : null;
            if (
              !sameBackend(pendingBackend(), backend) ||
              details.kind !== 'ready' ||
              blockedEffort
            )
              throw new UiError('Model unavailable: {model}. Choose another model.', {
                model: blockedEffort
                  ? `${details.kind === 'ready' ? details.choice.label : backendName(initialBackend)} · ${blockedEffort}`
                  : backendName(initialBackend),
              });
            let id = pendingCreated(attempt.slot);
            let sendFirst = true;
            if (id) {
              const previous = await readPendingSession(attempt.slot);
              id = pendingCreated(attempt.slot);
              if (id && previous) {
                const history = await host.query('agent', 'history', {
                  sessionId: id,
                  through: previous.through,
                  position: { kind: 'start' },
                  view: 'conversation',
                });
                if (history.kind !== 'ready')
                  throw new Error('Expected Agent conversation history.');
                sendFirst = !history.chunks.some((row) => row.role === 'user');
              }
            }
            const reusingSession = id !== null;
            id = await prepareSession(attempt, id, workspace, role, backend, hostCapabilities);
            requireUnchangedDraft();
            const effectiveAccess = isExternalBackend(backend) ? null : access;
            if (reusingSession || effectiveAccess !== null || requests !== null) {
              if (
                !controlsKnown() ||
                controls().some(
                  (original) => original.sessionId === id && original.method === 'metadata',
                )
              )
                throw new ActionPending();
              const observed = await host.query('agent', 'observe', {
                sessionId: id,
              });
              const session = observed.session;
              const change = draftPermissionChange(
                session,
                effectiveAccess,
                requests,
                hostCapabilities,
              );
              if (change) {
                const changed = await control('metadata', change);
                if (changed.kind !== 'committed')
                  throw new UiError('Sandbox settings rejected: {reason}', {
                    reason: changed.reason ?? changed.kind,
                  });
              }
            }
            if (reusingSession) {
              const choice = await control('selectBackend', {
                sessionId: id,
                backend,
              });
              if (choice.kind !== 'committed')
                throw new UiError('Model selection rejected: {reason}', {
                  reason: choice.reason ?? choice.kind,
                });
            }
            requireUnchangedDraft();
            const stored = await loadDraft(host.session(id));
            if (stored.revision > 0)
              throw new UiError(
                'The conversation draft changed. Open the conversation to review it.',
              );
            if (
              !currentSubmission(attempt) ||
              pendingSlot() !== attempt.slot ||
              taskIssue() !== null
            )
              return;
            prefills.set(id, { text, send: sendFirst, files, first: true });
            submission.set({ kind: 'handing_off', attempt, sessionId: id, task: 'pending' });
            const switched = await switchSession(id, {
              sessionId: null,
              instance: null,
            });
            if (switched) {
              await browsing.refresh();
            } else {
              abandonHandoff(attempt, id);
            }
          } catch (reason) {
            if (currentSubmission(attempt)) report(reason);
            else console.warn('Retired conversation submission failed', reason);
          } finally {
            settleSubmission(attempt);
          }
        })();
      },
    };
  });
  const usageComposer = () =>
    composerSession() ?? (selected() === null && pendingWorkspace() ? pendingComposer() : null);
  cleanup(() => {
    prefills.clear();
  });
  const confirmRemoval = async (id: string, origin: string | null) => {
    const stage = workspace();
    const current = () =>
      alive && !reloading() && !switching() && selected() === origin && workspace() === stage;
    if (!current()) return false;
    if (stage?.confirmLeaveSession && !(await stage.confirmLeaveSession(id, current))) return false;
    return current();
  };
  const changeBrowsedSession = async (
    action: SessionAction,
    origin: string | null,
    prefill?: { text: string; send: boolean },
  ): Promise<boolean> => {
    if (!alive || switching() || isRevisionControlActive(action.session.id))
      throw new UiError('This conversation action is no longer current.');
    const owner = handle();
    if (action.kind === 'remove' || action.kind === 'archive') {
      const surface = shell();
      let queueFlushed = true;
      try {
        await draftWriteQueue.drain(host, action.session.id);
      } catch {
        queueFlushed = false;
      }
      const flushed =
        queueFlushed &&
        (surface?.flushSessionDraft
          ? await surface.flushSessionDraft(action.session.id)
          : owner?.sessionId === action.session.id
            ? await owner.flushDraft()
            : true);
      if (!flushed)
        throw new UiError(
          'The draft is not ready to save. Return to the conversation to check its status.',
        );
      if (action.kind === 'remove' && !(await confirmRemoval(action.session.id, origin)))
        return false;
    }
    if (!alive) throw new UiError('This conversation action is no longer current.');
    const source = { sessionId: selected(), instance: overlay()?.instance ?? null };
    const result = await performSessionAction(control, action);
    if (result.kind === 'removed') {
      draftWriteQueue.clear(host, result.sessionId);
      await removeSelected(result.sessionId);
      if (alive) await browsing.refresh();
      return false;
    }
    if (result.kind === 'updated') {
      if (action.kind === 'archive')
        showArchiveUndo([sessionActionTarget(result.session)], (restore) =>
          changeBrowsedSession(restore, selected()),
        );
      if (shell()?.sessionChanged) await shell()!.sessionChanged!(result.session.id);
      else if (alive && handle()?.sessionId === result.session.id) await handle()!.refresh();
      if (alive) await browsing.refresh();
      return false;
    }
    if (!alive) return false;
    if (prefill !== undefined) prefills.set(result.session.id, prefill);
    const opened = await switchSession(result.session.id, source);
    if (!opened) prefills.delete(result.session.id);
    else
      forkNotice.set({
        id: result.session.id,
        source: action.session.id,
        title: action.session.title || tr('Untitled conversation'),
      });
    await browsing.refresh();
    return opened;
  };
  const stop = ({ sessionId, runId }: { sessionId: string | null; runId: RunId | null }) => {
    const owner = handle();
    if (
      !alive ||
      !(shell()?.visible() ?? false) ||
      !owner ||
      !owner.connected() ||
      selected() !== sessionId ||
      owner.sessionId !== sessionId ||
      owner.run() !== runId ||
      !runId
    )
      return;
    void owner.stop(runId).catch(report);
  };
  const stopAction = () =>
    inputAction(stop, {
      sessionId: selected(),
      runId: handle()?.run() ?? null,
    });
  const closeCommand = (context: ActionContext) =>
    alive &&
    selected() === context.sessionId &&
    (context.sessionId === null || handle()?.sessionId === context.sessionId) &&
    (context.instance === null ? overlay() === null : closeOverlay(context.instance));
  const terminalInterrupt =
    platform.idiom === 'terminal'
      ? createTerminalInterrupt({
          session: handle,
          blocked: () => overlay() !== null || !(shell()?.visible() ?? false),
          report,
          dismissOverlay: () => {
            const current = overlay();
            return current !== null
              ? closeOverlay(current.instance)
              : (shell()?.dismissRoute() ?? false);
          },
        })
      : null;
  const commandSessions = (context: ActionContext) => {
    if (closeCommand(context)) open({ kind: 'search', sessionId: context.sessionId });
  };
  const commandFind = (context: ActionContext) => {
    if (!closeCommand(context)) return;
    const owner = handle();
    if (owner?.openFind) {
      owner.openFind();
      return;
    }
    // With no conversation open, Find searches them all.
    open({
      kind: 'search',
      sessionId: context.sessionId,
      within: false,
    });
  };
  const commandNew = (context: ActionContext) => {
    if (!closeCommand(context) || tryRouteRootCreation()) return;
    void newConversation(context.sessionId);
  };
  // The Baka is one persistent Session per installation; the first open creates it
  // in the current conversation's workspace, later opens return the same Session.
  // `undefined` until the Host has answered; then the Baka Session or `null` for none.
  const bakaSession = side?.bakaSession ?? signal<string | null | undefined>(undefined);
  const bakaWorkers = createBakaWorkers(
    host,
    () => bakaSession() ?? null,
    () =>
      (!side && platform.idiom !== 'terminal') ||
      (Boolean(bakaSession()) && selected() === bakaSession()),
    () => selected(),
  );
  const connectionLost = computed(() => shell()?.connectionLost() ?? false);
  const isBakaSession = computed(() => {
    const bakaId = bakaSession();
    return Boolean(bakaId) && selected() === bakaId;
  });
  const sessionWorkspaceUi = computed(() =>
    resolveSessionWorkspaceCommands({
      isBakaSession: isBakaSession(),
      hasHandle: handle() !== null,
      hasWorkspace: workspace() !== null,
      workspaceUnavailable: Boolean(handle()?.workspaceUnavailable()),
    }),
  );
  effect(() => {
    const baka = isBakaSession();
    const lost = connectionLost();
    if (lost || (side && !baka)) return;
    untracked(() => {
      void Promise.resolve(host.hasService('settings'))
        .then((available) => (alive && available ? preferences() : undefined))
        .catch(() => undefined);
    });
  });
  const allActiveBakaWorkers = computed(() => {
    const bakaId = bakaSession();
    if (!bakaId) return [];
    return activeWorkers(
      bakaWorkers.sessions(),
      bakaId,
      bakaWorkers.progress(),
      bakaWorkers.receipts(),
    );
  });
  const localWaitingBakaWorkersCount = computed(
    () => allActiveBakaWorkers().filter((worker) => worker.activity === 'waiting').length,
  );
  const locallySettledChoices = signal<ReadonlySet<string>>(new Set());
  const markBakaChoiceSettled = (targetSessionId: string, sequence: number, choiceId: string) => {
    const key = `${targetSessionId}:${bakaChoiceItemKey(sequence, choiceId)}`;
    const prev = untracked(locallySettledChoices);
    if (prev.has(key)) return;
    const next = new Set(prev);
    next.add(key);
    locallySettledChoices.set(next);
  };
  const bakaChoiceActions = createBakaChoiceDispatcher((method, payload) =>
    host.control(method, payload),
  );
  const pinnedBakaTemplates = computed(() =>
    isBakaSession() ? pinnedPromptTemplates(promptTemplates.templates(host.rootId)) : [],
  );
  const pinnedPromptSendTarget = () => {
    const owner = handle();
    const session = composerSession();
    const bakaId = bakaSession();
    if (
      reloading() ||
      !bakaId ||
      !isBakaSession() ||
      !owner ||
      owner.sessionId !== bakaId ||
      !session ||
      !session.connected() ||
      !session.editable() ||
      session.modelDetails().kind !== 'ready' ||
      session.sendBlock() !== null
    ) {
      return null;
    }
    return owner;
  };
  const canSendPinnedPrompt = () => pinnedPromptSendTarget() !== null;
  const canInsertPinnedPrompt = () => {
    const owner = handle();
    const bakaId = bakaSession();
    return (
      !reloading() &&
      Boolean(bakaId) &&
      owner !== null &&
      owner.sessionId === bakaId &&
      owner.editable()
    );
  };
  const pinnedSendBlockMessage = () => {
    const session = composerSession();
    const block = session?.sendBlock();
    if (block) return block.message;
    if (session && !session.connected()) {
      return tr('Reconnecting updates… Your draft is kept.');
    }
    const model = session?.modelDetails();
    if (model?.kind === 'loading') return tr('Loading models…');
    if (model?.kind === 'unavailable') return tr('Choose a model.');
    return null;
  };
  const insertPinnedPrompt = (content: string) => {
    const bakaId = bakaSession();
    const owner = handle();
    if (!bakaId || !owner || owner.sessionId !== bakaId || !owner.editable() || holdingPrevious())
      return;
    const editor = composerEditor();
    if (editor?.insertText) {
      void editor
        .insertText(content)
        .then((result) => {
          if (result === 'applied' || result === 'composing') return;
          const latest = handle();
          if (!latest || latest.sessionId !== bakaSession() || !latest.editable()) return;
          latest.changeDraft(insertPromptTemplateDraft(latest.draft(), content));
          latest.focus();
        })
        .catch(() => undefined);
      return;
    }
    const next = insertPromptTemplateDraft(owner.draft(), content);
    owner.changeDraft(next);
    if (compactInput) {
      compactInput.focus();
      compactInput.setSelection?.(next.length, next.length);
      return;
    }
    owner.focus();
  };
  const activatePinnedPrompt = (
    template: PromptTemplate,
    modifiers: { alt: boolean; shift: boolean },
  ) => {
    const target = pinnedPromptSendTarget();
    dispatchPinnedPromptTemplate({
      template,
      modifiers,
      canSend: target !== null,
      canInsert: canInsertPinnedPrompt(),
      onSend: (text) => (target ? target.sendExternalPrompt(text) : 'blocked'),
      onInsert: insertPinnedPrompt,
      onSendBlocked: () => {
        const message = pinnedSendBlockMessage() ?? tr('Could not send the message.');
        toast.show({ id: 'pinned-prompt.refused', tone: 'warning', message });
      },
    });
  };
  const measureComposerCard = signal<(() => Promise<ComposerDropBounds | null>) | null>(null);
  let pane: ViewRef | undefined;
  // The whole conversation takes a reference: nobody has to aim at the message box.
  const measureChat = async (): Promise<ComposerDropBounds | null> => {
    const box = await pane?.measure().catch(() => null);
    return box ? { ...box.pagePosition, ...box.bounds.size } : null;
  };
  const referenceTarget: WorkspaceFileDropTarget = {
    measure: measureChat,
    insert(path) {
      if (holdingPrevious()) return;
      const name = decodeFilePath(path);
      if (name === null) {
        error.set(tr('This file name cannot be inserted as text.'));
        return;
      }
      void composerEditor()?.insertReference?.(fileInvocation(name)).catch(report);
    },
  };
  const fileDropTarget = () =>
    paneVisible() &&
    !hasOpenModalSurface() &&
    !reloading() &&
    !automationsOpen() &&
    !holdingPrevious() &&
    composerSession()?.editable() &&
    composerEditor()?.insertReference &&
    measureComposerCard()
      ? referenceTarget
      : null;
  const chatDropTarget = (): ChatDropTarget | null => {
    const sessionId = selected();
    if (sessionId === null || fileDropTarget() === null) return null;
    return {
      sessionId,
      measure: measureChat,
      insert(session) {
        const { rootId, ...local } = session;
        void composerEditor()
          ?.insertReference?.(sessionInvocation(rootId === host.rootId ? local : session))
          .catch(report);
      },
    };
  };
  // Memoized boolean keeps the waiting subscription steady when needsYouCount changes (e.g. 1 -> 2).
  const hasWaitingSessions = computed(
    () =>
      platform.idiom !== 'terminal' && browsing.filter() === 'all' && browsing.needsYouCount() > 0,
  );
  // Waiting conversations across all depths, subscribed only while needsYouCount > 0,
  // so waiting children can bubble under their visible parent row without extra cost at rest.
  const waitingChildren = createScopedCatalog(
    host,
    () => (hasWaitingSessions() ? { kind: 'all' } : null),
    { filter: 'needs_you', rootsOnly: false },
  );
  // A waiting bubble the user clicked into stays anchored in place until they navigate
  // away, while its live waiting badge clears immediately once approved.
  const stickyBubble = signal<AgentSession | null>(null);
  effect(() => {
    const id = selected();
    const sticky = untracked(() => stickyBubble());
    if (!sticky) return;
    if (id !== sticky.id) {
      stickyBubble.set(null);
      return;
    }
    const fresh = waitingChildren().find((session) => session.id === sticky.id);
    if (fresh && fresh.revision !== sticky.revision) stickyBubble.set(fresh);
  });
  type ReadSyncCatalog = {
    applySession?(session: AgentSession, options?: AuthoritativeSessionOptions): void;
    beginOptimisticMarkRead?(sessionId: string, target: OptimisticMarkRead): () => void;
  };
  const readSyncCatalogs: ReadSyncCatalog[] = [browsing, waitingChildren];
  const applyReadSession = (session: AgentSession, options?: AuthoritativeSessionOptions) => {
    if (!alive) return;
    batch(() => {
      for (const store of readSyncCatalogs) store.applySession?.(session, options);
    });
  };
  const beginOptimisticMarkRead = (sessionId: string, target: OptimisticMarkRead): (() => void) => {
    if (!alive) return () => {};
    let rollbacks: Array<() => void> = [];
    batch(() => {
      rollbacks = readSyncCatalogs
        .map((store) => store.beginOptimisticMarkRead?.(sessionId, target))
        .filter((rollback): rollback is () => void => rollback !== undefined);
    });
    let released = false;
    return () => {
      if (released) return;
      released = true;
      batch(() => {
        for (const rollback of rollbacks) rollback();
      });
    };
  };
  let notificationCatalogs: readonly (() => readonly AgentSession[] | null)[] = [];
  const notificationSessionsRef = signal<(() => readonly AgentSession[] | null) | null>(null);
  const notificationBakaHeadRef = signal<(() => BakaHead | null) | null>(null);
  const bakaSelfCatalogRef = signal<(() => readonly AgentSession[] | null) | null>(null);
  const notificationSessionsSource = () => notificationSessionsRef()?.() ?? null;
  const bakaSelfCatalogSource = () => bakaSelfCatalogRef()?.() ?? null;
  const notificationBakaHead = () => notificationBakaHeadRef()?.() ?? null;
  const resolvedBakaHead = () =>
    notificationBakaHead() ??
    (bakaSession()
      ? { isBaka: false, sessionId: bakaSession()!, through: 0, readThrough: 0 }
      : null);
  const nativeWorkers = () => effectiveFleet()?.bakaWorkbench?.nativeWorkers(host.rootId);
  const unreadSummary = computed<UnreadSummary>(() => {
    const appSessions = notificationSessionsSource();
    const head = resolvedBakaHead();
    return collectUnread(appSessions ?? browsing.sessions(), head, nativeWorkers());
  });
  const conversationUnreadSessions = computed(() =>
    unreadSummary().sessions.filter((session) => session.kind !== 'room'),
  );
  const unreadReady = computed(
    () =>
      !ownTitleBar ||
      Boolean(side) ||
      (notificationSessionsSource() !== null && notificationBakaHead() !== null),
  );
  const sortByGroup = computed(
    () =>
      platform.idiom !== 'terminal' &&
      browsing.filter() === 'all' &&
      browsing.scope().kind === 'all' &&
      sidebarPreferences.sortMode() === 'group',
  );
  if (!side) {
    effect(() => {
      if (sortByGroup()) return untracked(browsing.acquireGroupedSessions);
    });
  }
  const bubbledChildren = computed(() => {
    if (platform.idiom === 'terminal' || browsing.filter() !== 'all') return [];
    const lineage = notificationSessionsSource();
    const waitingById = new Map<string, AgentSession>();
    for (const session of waitingChildren()) waitingById.set(session.id, session);
    for (const session of conversationUnreadSessions()) {
      if (session.activity !== 'waiting' || session.parentSessionId === null) continue;
      const existing = waitingById.get(session.id);
      if (!existing || session.revision >= existing.revision) waitingById.set(session.id, session);
    }
    const known = lineage ? [...browsing.sessions(), ...lineage] : browsing.sessions();
    return selectBubbledChildren(
      [...waitingById.values()],
      known,
      bakaSession() ?? null,
      stickyBubble(),
      nativeWorkers(),
    );
  });
  const visibleWorkspaceSessions = computed(() => {
    const loaded = browsing.sessions();
    const merged =
      browsing.filter() === 'all' && browsing.scope().kind === 'all'
        ? mergeUnreadSessions(
            sortByGroup() ? mergeGroupedSessions(loaded, browsing.groupedSessions()) : loaded,
            conversationUnreadSessions(),
            bubbledChildren(),
          )
        : loaded;
    return workspaceSessions(
      merged,
      bakaSession() ?? null,
      browsing.filter(),
      platform.idiom !== 'terminal',
      nativeWorkers(),
    );
  });
  // Explicit ancestor ids of the selected conversation, resolved once per selection change
  // rather than re-querying on every catalog revision.
  const selectedAncestors = signal<readonly string[]>([]);
  effect(() => {
    const id = selected();
    if (!id) {
      selectedAncestors.set([]);
      return;
    }
    const known =
      untracked(browsing.sessions).find((session) => session.id === id) ??
      untracked(waitingChildren).find((session) => session.id === id);
    if (known) {
      selectedAncestors.set(
        known.ancestorIds?.length
          ? known.ancestorIds
          : known.parentSessionId
            ? [known.parentSessionId]
            : [],
      );
      return;
    }
    let cancelled = false;
    void host
      .query('agent', 'sessionMetadata', { sessionIds: [id] })
      .then((page) => {
        if (!alive || cancelled) return;
        const meta = page.sessions[0];
        if (!meta) return;
        selectedAncestors.set(
          meta.ancestorIds?.length
            ? meta.ancestorIds
            : meta.parentSessionId
              ? [meta.parentSessionId]
              : [],
        );
      })
      .catch(() => {
        if (alive && !cancelled) selectedAncestors.set([]);
      });
    cleanup(() => {
      cancelled = true;
    });
  });
  const selectedRoot = computed(() => {
    const id = selected();
    if (!id) return null;
    const listed = new Set(browsing.sessions().map((session) => session.id));
    if (listed.has(id)) return id;
    return selectedAncestors().find((ancestor) => listed.has(ancestor)) ?? null;
  });
  const refreshBakaSession = async () => {
    const head = await host.query('agent', 'bakaOutbox', { limit: 0 });
    if (alive) bakaSession.set(head.sessionId ?? null);
    return head.sessionId ?? null;
  };
  if (!side?.bakaSession) void refreshBakaSession().catch(() => {});
  const commandBaka = (context: ActionContext) => {
    const sessionId = context.sessionId;
    if (!closeCommand(context)) return;
    if (!side && effectiveFleet()?.openBakaOn) {
      effectiveFleet()!.openBakaOn!();
      return;
    }
    withAutomationsLeave(() => {
      if (!alive) return;
      closeAutomations();
      void (async () => {
        try {
          error.set('');
          // The Host decides whether the current Baka is still usable or a new one is needed;
          // the cached id only serves presentation. It returns an existing Baka unchanged.
          const result = await control('openBaka', {});
          if (!alive) return;
          if (result.kind !== 'opened')
            throw new UiError('Baka could not be opened: {reason}', {
              reason: result.reason ?? result.kind,
            });
          bakaSession.set(result.sessionId);
          await switchSession(result.sessionId, { sessionId, instance: null });
          if (result.created) await browsing.refresh();
        } catch (reason) {
          report(reason);
        }
      })();
    });
  };
  const restartBaka = async () => {
    const current = bakaSession();
    const owner = handle();
    if (!alive || !current || owner?.sessionId !== current) return;
    const observed = await host.query('agent', 'observe', { sessionId: current });
    const originalTitle = observed.session.title;
    const originalLabels = observed.session.labels;
    // Date the old Baka first, so the archived one is told apart from the new one.
    const now = new Date();
    const two = (value: number) => String(value).padStart(2, '0');
    const stamp = `${two(now.getMonth() + 1)}-${two(now.getDate())} ${two(now.getHours())}:${two(now.getMinutes())}`;
    const renamed = await control('metadata', {
      sessionId: current,
      expectedRevision: observed.session.revision,
      title: `${originalTitle} · ${stamp}`,
      labels: originalLabels,
    });
    if (renamed.kind !== 'committed')
      throw new UiError('The current Baka could not be renamed: {reason}', {
        reason: renamed.reason ?? renamed.kind,
      });
    const revertRename = () =>
      control('metadata', {
        sessionId: current,
        expectedRevision: renamed.session.revision,
        title: originalTitle,
        labels: originalLabels,
      }).catch(() => {});
    let archived;
    try {
      archived = await control('changeSession', {
        sessionId: current,
        expectedRevision: renamed.session.revision,
        action: 'archive',
      });
    } catch (reason) {
      await revertRename();
      throw reason;
    }
    if (archived.kind !== 'changed') {
      if (archived.kind !== 'revision_conflict') await revertRename();
      if (archived.kind === 'rejected' && archived.reason === 'busy')
        throw new UiError(
          'Baka or one of its sub-conversations is still active, has queued messages, or needs your input. Finish it before starting over.',
        );
      throw new UiError('The current Baka could not be archived: {reason}', {
        reason: archived.reason ?? archived.kind,
      });
    }
    const result = await control('openBaka', {});
    if (!alive) return;
    if (result.kind !== 'opened')
      throw new UiError('Baka could not be opened: {reason}', {
        reason: result.reason ?? result.kind,
      });
    bakaSession.set(result.sessionId);
    await switchSession(result.sessionId, { sessionId: current, instance: null });
    await browsing.refresh();
  };
  const commandWorkspace = (context: ActionContext) => {
    if (context.sessionId && context.sessionId === bakaSession()) return;
    if (closeCommand(context)) void openWorkspacePicker(context.sessionId);
  };
  const commandModels = (context: ActionContext) => {
    if (!closeCommand(context)) return;
    if (context.sessionId === null && pendingWorkspace()) {
      pendingModelInstance.set(pendingModelInstance() === null ? ++overlayInstance : null);
      return;
    }
    open({ kind: 'models', sessionId: context.sessionId });
  };
  const commandSettings = (
    context: ActionContext,
    page: 'connections' | 'memory' | 'skills' | 'mcp' | 'roles',
  ) => {
    if (closeCommand(context)) open({ kind: 'settings', sessionId: context.sessionId, page });
  };
  const commandFiles = (context: ActionContext) => {
    if (context.sessionId && context.sessionId === bakaSession()) return;
    if (closeCommand(context) && context.sessionId)
      resources.openFiles({ sessionId: context.sessionId });
  };
  const previewTerminal = async (sessionId: string, ref: string, restoreFocus: () => boolean) => {
    if (!alive || selected() !== sessionId || overlay()) return;
    browserFocus.set(false);
    try {
      await requireWorkspace().openAgentTerminal({ sessionId, ref }, restoreFocus);
    } catch (reason) {
      report(reason);
    }
  };
  const openLink = async (
    sessionId: string,
    target: string,
    restoreFocus: () => boolean,
    sourceSessionId = sessionId,
  ) => {
    if (!alive || selected() !== sessionId || overlay()) return;
    const remote = qualifiedSessionFromLink(target);
    if (remote) {
      await shell()?.roomDirectory?.openAgent(remote.rootId, remote.sessionId);
      return;
    }
    try {
      await requireWorkspace().openLink(sessionId, target, restoreFocus, sourceSessionId);
    } catch (reason) {
      report(reason);
    }
  };
  const commandLatest = (context: ActionContext & { turnId: string | null }) => {
    if (closeCommand(context)) handle()?.jumpLatest(context.turnId);
  };
  const commandHistory = (context: ActionContext) => {
    if (closeCommand(context)) handle()?.focusHistory();
  };
  const commandActivity = (context: ActionContext & { turnId: string | null }) => {
    if (closeCommand(context)) handle()?.focusActivity(context.turnId);
  };
  const commandStop = (context: ActionContext & { runId: RunId | null }) => {
    if (closeCommand(context) && handle()?.connected())
      void handle()?.stop(context.runId).catch(report);
  };
  const commandQueue = (context: ActionContext) => {
    if (!closeCommand(context)) return false;
    const owner = handle();
    if (!owner) return false;
    owner.sendRendered({
      owner: owner.sessionId,
      text: owner.draft(),
      backend: owner.backend(),
      attachments: owner.attachments.ids(),
      quotes: owner.quotes(),
      delivery: 'queue',
    });
    owner.focus();
    return true;
  };
  const pendingGoalError = createText();
  const goalCreating = signal(false);
  const pendingGoal: import('../../../../packages/plugin-sdk/src/composer-view.js').ComposerGoal = {
    view: () => ({ enabled: true, current: null }),
    pending: () => goalCreating() || pendingFileBusy(),
    error: pendingGoalError,
    change: async () => false,
    edit: async () => false,
    async create(objective, tokenBudget) {
      const workspace = pendingWorkspace();
      if (
        !workspace ||
        !workspaceReady() ||
        taskIssue() !== null ||
        goalCreating() ||
        pendingSending() ||
        pendingFileBusy() ||
        pendingCreateUncertain()
      )
        return false;
      const generation = pendingDraftGeneration();
      const role = pendingRole();
      const draft = pendingText();
      const files = pendingFiles().map((item) => item.file);
      const access = clipAccessByRole(draftAccess(), role);
      const requests = pendingRequests();
      const { hostCapabilities } = draftHost();
      const attempt: SubmissionAttempt = { slot: pendingSlot() };
      const owns = () =>
        alive &&
        selected() === null &&
        pendingSlot() === attempt.slot &&
        taskIssue() === null &&
        pendingWorkspace() === workspace &&
        pendingDraftGeneration() === generation;
      const requireOwner = () => {
        if (!owns()) throw new UiError('Conversation navigation was cancelled.');
      };
      goalCreating.set(true);
      submission.set({ kind: 'preparing', attempt });
      pendingGoalError.set('');
      try {
        await pendingDefaultRead;
        requireOwner();
        const initialBackend = pendingBackend();
        if (!initialBackend) throw new UiError('Choose a model.');
        await pendingModel.refreshModel();
        requireOwner();
        const model = pendingModelDetails();
        const backend =
          model.kind === 'ready'
            ? (selectionForChoice(initialBackend, model.choice) ?? initialBackend)
            : initialBackend;
        if (
          !sameBackend(pendingBackend(), backend) ||
          model.kind !== 'ready' ||
          unsupportedThinkingLevel(backend, model.choice)
        )
          throw new UiError('Choose a model.');
        let id = pendingCreated(attempt.slot);
        const reusingSession = id !== null;
        id = await prepareSession(attempt, id, workspace, role, backend, hostCapabilities);
        requireOwner();
        const effectiveAccess = isExternalBackend(backend) ? null : access;
        const session = (await host.query('agent', 'observe', { sessionId: id })).session;
        const change = draftPermissionChange(session, effectiveAccess, requests, hostCapabilities);
        if (change) {
          const changed = await control('metadata', change);
          if (changed.kind !== 'committed')
            throw new Error(`Goal conversation permission update rejected: ${changed.kind}`);
        }
        requireOwner();
        if (reusingSession) {
          const chosen = await control('selectBackend', {
            sessionId: id,
            backend,
          });
          if (chosen.kind !== 'committed')
            throw new Error(`Goal model selection rejected: ${chosen.kind}`);
        }
        const observed = (await host.query('agent', 'observe', { sessionId: id })).session;
        requireOwner();
        const prior = await host.query('agent', 'goal', { sessionId: id });
        if (
          prior.current &&
          (prior.current.objective !== objective || prior.current.tokenBudget !== tokenBudget)
        )
          throw new UiError('Finish or cancel the current Goal before starting another.');
        requireOwner();
        if (!prior.current) {
          const created = await control('changeGoal', {
            sessionId: id,
            kind: 'create',
            objective,
            tokenBudget,
            start: true,
            approval: {
              target: {
                sessionId: id,
                workspace: observed.workspace,
                permissions: observed.permissions,
                boundaryRevision: observed.boundaryRevision,
                binding: observed.binding,
              },
              backend,
            },
          });
          if (created.kind === 'conflict')
            throw new UiError('The Goal changed. Review it and try again.');
          if (created.kind === 'rejected') throw goalRejection(created.reason);
        }
        requireOwner();
        const text = /^\s*\/goal(?:\s|$)/u.test(draft) ? '' : draft;
        prefills.set(id, { text, send: false, files, first: true });
        submission.set({ kind: 'handing_off', attempt, sessionId: id, task: 'pending' });
        const switched = await switchSession(id, {
          sessionId: null,
          instance: overlay()?.instance ?? null,
        });
        if (!switched) {
          abandonHandoff(attempt, id);
          return false;
        }
        await browsing.refresh();
        return true;
      } catch (reason) {
        console.warn('Goal start failed', reason);
        if (owns() && currentSubmission(attempt))
          pendingGoalError.set(errorText(reason, 'Could not start the goal.'));
        return false;
      } finally {
        if (alive) {
          goalCreating.set(false);
          settleSubmission(attempt);
        }
      }
    },
  };
  const commandGoal = async (context: ActionContext, objective?: string) => {
    if (!closeCommand(context)) return false;
    const goal = handle()?.goal ?? (pendingWorkspace() ? pendingGoal : null);
    if (!goal) return false;
    if (objective?.trim()) {
      const current = goal.view()?.current;
      if (current && current.status !== 'cancelled' && current.status !== 'achieved') {
        open({ kind: 'goal', sessionId: context.sessionId, goal, objective: objective.trim() });
        return true;
      }
      const owner = handle();
      const accepted = await goal.create(objective.trim(), null);
      if (!accepted && alive && selected() === context.sessionId && handle() === owner)
        open({ kind: 'goal', sessionId: context.sessionId, goal, objective: objective.trim() });
      return accepted;
    }
    open({ kind: 'goal', sessionId: selected(), goal });
    return true;
  };
  const commandCompact = async (context: ActionContext, prompt?: string) => {
    if (!closeCommand(context)) return false;
    const owner = handle();
    if (!owner) return false;
    open({ kind: 'compact', sessionId: owner.sessionId, owner, prompt });
    return true;
  };
  const ownedContributions = computed(
    () =>
      new Map(
        runtime
          .contributions()
          .filter(
            (item) => JSON.stringify(item.instance.instance) === JSON.stringify(context.instance),
          )
          .map((item) => [item.id, item]),
      ),
  );
  const invokeCommand = ({
    id,
    sessionId,
    argument,
  }: {
    id: string;
    sessionId: string | null;
    argument?: string;
  }) => {
    if (selected() !== sessionId) return;
    const contribution = ownedContributions().get(id);
    const originalOverlay = overlay();
    if (contribution)
      void runtime
        .invoke(
          contribution,
          { sessionId, argument },
          () => selected() === sessionId && overlay() === originalOverlay,
        )
        .catch(report);
  };
  const invokeOwn = (id: string, argument?: string) =>
    invokeCommand({ id, sessionId: selected(), argument });
  const changeTextSize = (step: number) => {
    const settings = runtime.view(context.configuration.settings as UiTarget, settingsViewContract);
    const command = runtime
      .contributions()
      .find(
        (item) =>
          item.id === 'appearanceTextSize' &&
          JSON.stringify(item.instance.instance) === JSON.stringify(settings.instance.instance),
      );
    if (command)
      void runtime
        .invoke(command, {
          sessionId: selected(),
          argument: step > 0 ? '+1' : String(step),
        })
        .catch(report);
  };
  // A side pane binds its conversation's keys within itself, so they take
  // over from the main pane's only while focus is there.
  const unbindKeys: (() => void)[] = [];
  const unbindEditorKeys: (() => void)[] = [];
  cleanup(() => {
    for (const unbind of [...unbindKeys.splice(0), ...unbindEditorKeys.splice(0)]) unbind();
  });
  const backFromConversation = () => {
    if (overlay() !== null) return;
    const work = effectiveFleet()?.bakaWorkbench;
    const ref = work?.selected();
    if (!side && work?.active() && (!ref || work.managed(ref))) work.openBaka();
    else handle()?.stepSibling?.(-1);
  };
  const bindKeys = (input?: ComposerFocusHandle, into?: (() => void)[]) => {
    if (input) {
      if (terminalInterrupt) {
        unbindEditorKeys.push(
          input.bindKey('ctrl+c', terminalInterrupt.interrupt, { fallback: true }),
        );
      }
      unbindEditorKeys.push(
        input.bindKey('mod+[', () => {
          backFromConversation();
        }),
      );
      unbindEditorKeys.push(
        input.bindKey('mod+]', () => {
          if (overlay() === null) handle()?.stepSibling?.(1);
        }),
      );
    }
    const target = into ?? (input ? unbindEditorKeys : unbindKeys);
    const bind = (key: string, action: () => void) => {
      const unbind = input
        ? input.bindKey(key, action)
        : keymap.bind(key, action, { when: 'always' });
      target.push(unbind);
    };
    bind('mod+p', () => invokeOwn('commands'));
    if (ownTitleBar) bind('mod+f', () => invokeOwn('find'));
    bind('mod+g', () => invokeOwn('models'));
    bind('mod+l', () => invokeOwn('latest'));
    if (!side || input) {
      bind('alt+up', () => invokeOwn('history-focus'));
      bind('alt+down', () => invokeOwn('activity-focus'));
    }
    if (side) return;
    bind('mod+o', () => invokeOwn('sessions'));
    bind('mod+n', () => invokeOwn('new'));
    if (ownTitleBar) {
      bind('mod+shift+]', () => stepSession(1));
      bind('mod+shift+[', () => stepSession(-1));
    }
  };
  const paneFocused = signal(false);
  const turnNavActiveSessions = signal<ReadonlySet<string>>(new Set());
  const transcriptNavActive = computed(() => {
    const activeId = selected();
    return activeId !== null && turnNavActiveSessions().has(activeId);
  });
  const setTurnNavActive = (sessionId: string, active: boolean) => {
    const current = untracked(turnNavActiveSessions);
    if (current.has(sessionId) === active) return;
    const next = new Set(current);
    if (active) next.add(sessionId);
    else next.delete(sessionId);
    turnNavActiveSessions.set(next);
  };
  const requestFocused = signal(false);
  const computerViewport = signal({ width: 0, height: 0 });
  if (!side) {
    bindKeys();
    effect(() => {
      const fleetBakaId = effectiveFleet()?.catalog.bakaStates().get(host.rootId)?.sessionId;
      if (alive && fleetBakaId && bakaSession() !== fleetBakaId) bakaSession.set(fleetBakaId);
    });
    if (ownTitleBar) {
      // Track only active or unread sessions app-wide instead of paginating every idle root.
      const activeOrUnread = createScopedCatalog(host, () => ({ kind: 'all' }), {
        filter: 'active_or_unread',
        rootsOnly: false,
      });
      const bakaHead = watchBakaHead(host);
      effect(() => {
        const head = bakaHead();
        if (alive && head) bakaSession.set(head.sessionId ?? null);
      });
      notificationCatalogs = [activeOrUnread];
      readSyncCatalogs.push(activeOrUnread);
      notificationBakaHeadRef.set(() => bakaHead());
      const notificationSessions = computed(() =>
        activeOrUnread.ready() ? activeOrUnread() : null,
      );
      notificationSessionsRef.set(notificationSessions);
      watchNotifications({
        sessions: notificationSessions,
        nativeWorkers,
        baka: bakaHead,
        viewing: (id) =>
          viewing(id) || window.sideViewing(id) || (shell()?.roomViewing?.(id) ?? false),
        rootId: host.rootId,
        async readSession(sessionId) {
          const detail = await host.query('agent', 'sessionRead', {
            sessionId,
            view: 'status_only',
          });
          if (!('session' in detail)) throw new Error('Expected session status from SessionRead');
          return detail;
        },
      });
    } else if (!side) {
      const bakaHead = watchBakaHead(host);
      effect(() => {
        const head = bakaHead();
        if (alive && head) bakaSession.set(head.sessionId ?? null);
      });
      notificationBakaHeadRef.set(() => bakaHead());
      // Independent active_or_unread root subscription whenever this local root is not
      // already covered by ownTitleBar's activeOrUnread or by rootCatalog (e.g. Terminal
      // fleets exclude localRootId), so switching to Archived or Needs you preserves Baka state.
      const bakaSelfCatalog = createScopedCatalog(
        host,
        () => {
          const fleet = effectiveFleet();
          return needsStandaloneBakaSelfCatalog({
            hasAppActiveOrUnread: false,
            hasBakaSession: Boolean(bakaSession()),
            hasFleet: Boolean(fleet),
            fleetLocalRootId: fleet?.localRootId ?? null,
            hostRootId: host.rootId,
          })
            ? { kind: 'all' }
            : null;
        },
        { kind: 'agent', filter: 'active_or_unread', rootsOnly: true },
      );
      readSyncCatalogs.push(bakaSelfCatalog);
      bakaSelfCatalogRef.set(() => (bakaSelfCatalog.ready() ? bakaSelfCatalog() : null));
    }
  }
  const recoverControls = async () => {
    if (recovering() || projectActionBusy()) return;
    recovering.set(true);
    let responseConfirmed = false;
    let failed = false;
    try {
      const originals = await host.pendingControls();
      for (const original of originals) {
        const creating =
          original.method === 'create'
            ? [chat, task].find((slot) => {
                const target = slot()?.target;
                return target?.kind === 'creating' && target.operationId === original.id;
              })
            : undefined;
        try {
          const reply = await host.recoverControl(original.id);
          if (!alive) return;
          if (original.method === 'stop' && reply?.receipt?.kind === 'recorded') {
            // Stop is idempotent for this Run. Keep the original receipt and let the user retry.
            await host.dismissControl(original.id);
            if (reply.receipt.outcome?.kind !== 'returned') {
              failed = true;
              report(new UiError('Maka could not confirm that the run stopped. Try Stop again.'));
              continue;
            }
          }
          if (
            original.method === 'project' &&
            reply?.receipt?.kind === 'recorded' &&
            reply.receipt.outcome?.kind === 'unknown'
          ) {
            await host.dismissControl(original.id);
            toast.show({
              id: 'workbench.add-project-error',
              tone: 'danger',
              message: tr('The original result is unconfirmed. Check its receipt.'),
            });
            continue;
          }
          if (reply?.receipt?.kind === 'recorded' && reply.receipt.outcome?.kind === 'unresolved')
            continue;
          if (creating) recordDraftReceipt(creating, reply);
          const result = returned(original.method, reply);
          if (
            original.method === 'respond' &&
            original.sessionId &&
            original.correlation !== null &&
            typeof original.correlation === 'object' &&
            'requestId' in original.correlation &&
            typeof original.correlation.requestId === 'string'
          )
            responseConfirmed =
              presentInteraction(
                {
                  sessionId: original.sessionId,
                  requestId: original.correlation.requestId,
                },
                result,
              ) || responseConfirmed;
          if (
            original.method === 'changeSession' &&
            result.kind === 'removed' &&
            result.sessionId === original.sessionId
          )
            await removeSelected(result.sessionId);
          if (original.method === 'fork' && result.kind === 'forked')
            recoveredFork.set({
              id: result.session.id,
              title: result.session.title,
            });
          if (original.method === 'openBaka' && result.kind === 'opened') {
            bakaSession.set(result.sessionId);
            await switchSession(result.sessionId, { sessionId: selected(), instance: null });
          }
          if (!creating && original.method === 'create' && result.kind === 'created') {
            const opened = await switchSession(result.session.id, {
              sessionId: selected(),
              instance: null,
            });
            if (opened && selected() === result.session.id && !result.session.backend)
              open({
                kind: 'models',
                sessionId: result.session.id,
                focusOnClose: 'composer',
              });
          }
        } catch (reason) {
          if (creating && errorMessage(reason) === 'client operation ended before dispatch')
            setDraftTarget(creating, null);
          if (!(reason instanceof ActionPending)) {
            failed = true;
            if ((original.sessionId ?? null) === selected()) report(reason);
          }
        }
      }
      const owner = handle();
      if (owner && selected() === owner.sessionId) await owner.refresh();
      await browsing.refresh();
    } catch (reason) {
      failed = true;
      report(reason);
    } finally {
      await refreshControls().catch((reason) => {
        failed = true;
        controlsKnown.set(false);
        report(reason);
      });
      if (alive) {
        recovering.set(false);
        if (!failed && !responseConfirmed && controls().length === 0) status.set('');
      }
    }
  };
  const openBrowsed = ({ id, origin }: { id: string; origin: string | null }) =>
    selectBrowsed(id, origin);
  const previewImage = (image: ImagePreview) => {
    if (!alive || selected() !== image.source.read.sessionId || overlay()) return;
    browserFocus.set(false);
    try {
      requireWorkspace().openImage(image);
    } catch (reason) {
      report(reason);
    }
  };
  const openAttachment = (attachment: AttachmentFilePreview) => {
    if (!alive || selected() !== attachment.sessionId || overlay()) return;
    browserFocus.set(false);
    try {
      requireWorkspace().openAttachment?.(attachment);
    } catch (reason) {
      report(reason);
    }
  };
  const closeSidebar = () => {
    if (!alive || !(shell()?.visible() ?? false) || overlay()) return;
    sidebarExpanded.set(false);
    browserFocus.set(false);
    if (!isCompactViewport()) handle()?.focus();
  };
  const sidebarShown = () =>
    overlay()?.kind === 'sessions' ||
    (sidebarExpanded() &&
      (platform.idiom !== 'terminal' || shell()?.sidebarDocked() || isCompactViewport()));
  const bakaWorkerPillsVisible = computed(() => {
    if (side || !isBakaSession() || !paneVisible()) return false;
    const work = effectiveFleet()?.bakaWorkbench;
    if (work && host.rootId !== work.managerRootId()) return false;
    return shouldShowBakaWorkerPillsForMode(composerToolbar.bakaWorkerPills(), sidebarShown());
  });
  const bakaWorkerPillsDotVisible = () => paneVisible() && foreground();
  const bakaWorkerPills = computed<readonly BakaWorkerPillItem[]>(() => {
    if (!bakaWorkerPillsVisible()) return [];
    const work = effectiveFleet()?.bakaWorkbench;
    return deriveBakaWorkerPills({
      workItems: work ? work.items() : undefined,
      isOnline: work ? work.online : undefined,
      resolveTarget: work ? work.openTarget : undefined,
      managerEnabled: work ? work.enabled() : true,
      localWorkers: allActiveBakaWorkers(),
      localRootId: host.rootId,
    });
  });
  const openBakaWorkerPill = (pill: BakaWorkerPillItem, modifiers: { alt: boolean }) => {
    if (!pill.canOpen) return;
    const work = effectiveFleet()?.bakaWorkbench;
    if (work && pill.workItem) {
      if (modifiers.alt) {
        const beside = work.besideTarget(pill.workItem);
        if (beside) work.openBeside(beside);
        return;
      }
      work.openItem(pill.workItem);
      return;
    }
    if (!pill.target) return;
    if (modifiers.alt) {
      shell()?.openBeside?.(pill.target.sessionId);
      return;
    }
    void shell()?.openSession(pill.target.sessionId).catch(report);
  };
  const toggleSidebar = (request: { sessionId: string | null; expanded: boolean }) => {
    if (
      !alive ||
      !(shell()?.visible() ?? false) ||
      (shell()?.blocked() ?? false) ||
      selected() !== request.sessionId ||
      sidebarShown() !== request.expanded
    )
      return;
    const current = overlay();
    if (current && current.kind !== 'sessions') return;
    if (platform.idiom !== 'terminal') {
      sidebarExpanded.set(!request.expanded);
      return;
    }
    if (!request.expanded) {
      open({ kind: 'sessions', sessionId: request.sessionId });
      return;
    }
    if (current) closeOverlay(current.instance);
    if (current?.kind === 'sessions') handle()?.focus();
    else closeSidebar();
  };
  const navigationDocked = () =>
    (shell()?.sidebarShown() ?? false) &&
    (shell()?.sidebarDocked() ?? false) &&
    overlay()?.kind !== 'sessions';
  const browserHeader = (sessionId: string | null, foreground = false): BrowserHeader => ({
    navigationDocked: navigationDocked(),
    previewDocked: shell()?.previewDocked() ?? false,
    expanded: sidebarShown(),
    hidden: overlay()?.kind === 'sessions' && !foreground,
    toggle: inputAction(toggleSidebar, { sessionId, expanded: sidebarShown() }),
    sidebarHover: shell()?.sidebarHover,
    close: shell()?.closePane,
  });
  // The bindings above take the same keys first; the menu shows and offers them.
  if (!side)
    applicationMenu({
      newConversation: () => invokeOwn('new'),
      chooseWorkspace: () => invokeOwn('workspace'),
      sessions: () => invokeOwn('browse'),
      search: () => invokeOwn('sessions'),
      find: () => window.command('find'),
      commands: () => window.command('commands'),
      models: () => window.command('models'),
      latest: () => window.command('latest'),
      nextSession: () => stepSession(1),
      previousSession: () => stepSession(-1),
      settings: () => {
        if (shell() && !reloading()) open({ kind: 'settings', sessionId: selected() });
      },
      openUpdates: () => {
        overlay.set(null);
        shell()?.openSettings(undefined, 'general');
      },
      checkForUpdates: () => {
        overlay.set(null);
        shell()?.openSettings(undefined, 'general');
        void appUpdater.check();
      },
      sidebarShown,
      toggleSidebar: () => toggleSidebar({ sessionId: selected(), expanded: sidebarShown() }),
      textSize: changeTextSize,
      resetTheme: appearance.resetLook,
    });
  // The conversation below (1) or above (-1) the open one in the session browser.
  // Kept here so the browser's collapsed workspaces outlive its unmounting
  // and stepping between conversations skips them as the browser does.
  const collapsedGroups = signal<ReadonlySet<string>>(new Set());
  const stepSession = (step: 1 | -1) => {
    const current = overlay();
    if (current && current.kind !== 'sessions') return;
    const visible = visibleWorkspaceSessions();
    const mode =
      platform.idiom !== 'terminal' && browsing.filter() === 'all'
        ? sidebarPreferences.sortMode()
        : 'project';
    const groups = desktopSidebarGroups(visible, browsing.projects(), bubbledChildren(), {
      mode,
      customGroups: browsing.sessionGroups(),
      withEmpty: false,
      attachBubbles: platform.idiom !== 'terminal' && browsing.filter() === 'all',
    });
    const rendered = new Set(groups.flatMap((group) => group.sessions));
    const currentId = switchCoordinator.targetId() ?? selected();
    const anchor = rendered.has(currentId ?? '') ? currentId : selectedRoot();
    const rows = browserOrder(groups, collapsedGroups(), anchor);
    // A side question opens beside its conversation, so stepping onto one would step back.
    const sides = new Set(visible.filter((session) => session.branch?.side).map(({ id }) => id));
    const index = rows.indexOf(anchor ?? '');
    const direction = index === -1 ? 1 : step;
    let at = index === -1 ? 0 : index + step;
    while (at >= 0 && at < rows.length && sides.has(rows[at])) at += direction;
    const next = rows[at];
    if (next && next !== currentId) void selectBrowsed(next, selected());
  };
  // A listed side question opens as its card beside the conversation it was asked from, so
  // the user stays there. If the parent was removed, App falls back to opening the side question
  // as a standalone conversation under the same navigation generation.
  const openBrowsedSide = (
    id: string,
    source: ActionContext,
    options?: { preempt?: boolean },
  ): Promise<'opened' | 'opened-standalone' | 'blocked'> | null => {
    const branch = browsing.sessions().find((session) => session.id === id)?.branch;
    const open = shell()?.openSideQuestion;
    if (!branch?.side || !open) return null;
    const parent = branch.sessionId;
    const preempt = options?.preempt ?? false;
    const current = () =>
      alive && selected() === source.sessionId && (overlay()?.instance ?? null) === source.instance;
    if (!current() || reloading() || (!preempt && switching())) return Promise.resolve('blocked');
    const sourceOverlay = overlay();
    return switchCoordinator.run(async (isLatest) => {
      const stillLatest = () => alive && isLatest();
      try {
        if (!(await open(id, parent)) || !stillLatest()) return 'blocked';
        const currentSelected = selected();
        if (currentSelected !== parent && currentSelected !== id) return 'blocked';
        if (overlay() === sourceOverlay) overlay.set(null);
        status.set('');
        return currentSelected === id ? 'opened-standalone' : 'opened';
      } catch (reason) {
        if (stillLatest() && current()) report(reason);
        return 'blocked';
      }
    });
  };
  effect(() => {
    const owner = handle();
    if (!owner) return;
    const anchor = side
      ? shell()?.takeRecallAnchor?.(owner.sessionId)
      : effectiveFleet()?.recall?.takeAnchor(host.rootId, owner.sessionId);
    if (anchor)
      untracked(() => void owner.reveal(anchor, () => alive && handle() === owner).catch(report));
  });
  const rawBakaOpenChoices = computed<readonly BakaOpenChoiceLike[]>(() => {
    const fromHead = notificationBakaHead()?.openChoices;
    return fromHead ?? effectiveFleet()?.catalog.bakaStates().get(host.rootId)?.openChoices ?? [];
  });
  effect(() => {
    const bakaId = bakaSession();
    const raw = rawBakaOpenChoices();
    const settled = untracked(locallySettledChoices);
    if (settled.size === 0) return;
    const activeKeys = new Set(
      bakaId
        ? raw.map((item) => `${bakaId}:${bakaChoiceItemKey(item.sequence, item.choices.id)}`)
        : [],
    );
    let pruned = false;
    const next = new Set<string>();
    for (const key of settled) {
      if (activeKeys.has(key)) next.add(key);
      else pruned = true;
    }
    if (pruned) locallySettledChoices.set(next);
  });
  const bakaOpenChoices = computed<readonly BakaOpenChoiceLike[]>(() => {
    const raw = rawBakaOpenChoices();
    const settled = locallySettledChoices();
    const bakaId = bakaSession();
    if (settled.size === 0 || !bakaId) return raw;
    return raw.filter(
      (item) => !settled.has(`${bakaId}:${bakaChoiceItemKey(item.sequence, item.choices.id)}`),
    );
  });
  const activeBakaOpenChoices = computed<readonly BakaOpenChoiceLike[]>(() => {
    const bakaId = bakaSession();
    if (!bakaId || selected() !== bakaId) return [];
    return bakaOpenChoices();
  });
  const ensureLocalSurface = async (): Promise<boolean> => {
    const fleet = navigationFleet();
    if (!fleet || fleet.localRootId === null || fleet.activeRootId() === fleet.localRootId) {
      return true;
    }
    return Boolean(await shell()?.openSession(null));
  };
  const openLocalOverlay = (build: () => OverlayTarget) => {
    void ensureLocalSurface().then((ready) => {
      if (ready && alive) open(build());
    });
  };
  const openOwnAutomations = (sessionFilter: string | null = null) => {
    if (side) return;
    const current = overlay();
    if (current?.kind === 'sessions') closeOverlay(current.instance);
    if (automationsOpen()) {
      if ((automationsView()?.sessionId ?? null) === sessionFilter) return;
      withAutomationsLeave(() => automationsView.set({ sessionId: sessionFilter }));
      return;
    }
    automationsView.set({ sessionId: sessionFilter });
  };
  const openAutomations = (sessionFilter: string | null = null) => {
    if (side) return;
    const fleet = effectiveFleet();
    if (fleet?.openAutomationsOn) {
      fleet.openAutomationsOn(host.rootId, sessionFilter);
      return;
    }
    void ensureLocalSurface().then((ready) => {
      if (!ready || !alive) return;
      openOwnAutomations(sessionFilter);
    });
  };
  let automationsLastSelected = selected();
  effect(() => {
    const next = selected();
    if (next !== automationsLastSelected) {
      automationsLastSelected = next;
      closeAutomations();
    }
  });
  const commitSelectBrowsed = async (
    id: string,
    origin: string | null,
  ): Promise<boolean | 'superseded'> => {
    const current = overlay();
    const instance = current?.kind === 'sessions' ? current.instance : null;
    const source = { sessionId: origin, instance: current?.instance ?? null };
    const sideAttempt = openBrowsedSide(id, source, { preempt: true });
    let claimedSequence = switchCoordinator.sequence();
    const side = sideAttempt === null ? null : await sideAttempt;
    if (side === 'blocked') {
      return switchCoordinator.sequence() !== claimedSequence ? 'superseded' : false;
    }
    if (side === null) {
      const attempt = switchSession(id, source, undefined, { preempt: true });
      claimedSequence = switchCoordinator.sequence();
      if (!(await attempt) || !alive || selected() !== id) {
        return switchCoordinator.sequence() !== claimedSequence ? 'superseded' : false;
      }
    }
    closeAutomations();
    if (instance !== null) closeOverlay(instance);
    browserFocus.set(false);
    if (isCompactViewport()) sidebarExpanded.set(false);
    else if (side === null || side === 'opened-standalone') focusSelectedSession(id);
    return true;
  };
  const selectBrowsed = async (
    id: string,
    origin: string | null,
  ): Promise<boolean | 'superseded'> => {
    if (automationsOpen() && automationsLeaveGuard) {
      let deferred: Promise<boolean | 'superseded'> | null = null;
      const immediate = automationsLeaveGuard(() => {
        deferred = commitSelectBrowsed(id, origin);
      });
      return immediate && deferred ? await deferred : false;
    }
    return commitSelectBrowsed(id, origin);
  };
  const commitOpenRecalled = async (
    instance: number | null,
    origin: string | null,
    target: RecallTarget,
  ) => {
    if (!alive || selected() !== origin) return false;
    if (instance !== null && overlay()?.instance !== instance) return false;
    const opened = await switchSession(
      target.ref.sessionId,
      { sessionId: origin, instance },
      target.anchor,
      { preempt: true },
    );
    if (!opened || !alive || selected() !== target.ref.sessionId) return false;
    closeAutomations();
    if (!target.anchor) handle()?.jumpLatest(null);
    browserFocus.set(false);
    return true;
  };
  const openRecalled = async (instance: number, origin: string | null, target: RecallTarget) => {
    if (!alive || overlay()?.instance !== instance || selected() !== origin) return false;
    if (automationsOpen() && automationsLeaveGuard) {
      let deferred: Promise<boolean> | null = null;
      const immediate = automationsLeaveGuard(() => {
        closeOverlay(instance);
        deferred = commitOpenRecalled(null, origin, target);
      });
      if (!immediate) closeOverlay(instance);
      return immediate && deferred ? await deferred : false;
    }
    return commitOpenRecalled(instance, origin, target);
  };
  const expandProjectGroup = (projectId: string) => {
    const groupKey = `project:${projectId}`;
    if (!collapsedGroups().has(groupKey)) return;
    const next = new Set(collapsedGroups());
    next.delete(groupKey);
    collapsedGroups.set(next);
  };
  const forgetProjectGroup = (groupKey: string) => {
    if (collapsedGroups().has(groupKey)) {
      const next = new Set(collapsedGroups());
      next.delete(groupKey);
      collapsedGroups.set(next);
    }
  };
  const removingProject = signal(false);
  const projectRegistration = createProjectRegistrationController({
    host,
    useNativeFolderPicker: () => ownTitleBar,
    alive: () => alive,
    blocked: () =>
      connectionLost() || recovering() || removingProject() || pickingWorkspaceFolder(),
    refresh: () => browsing.refresh(),
    expandProject: expandProjectGroup,
    openPicker: () =>
      openLocalOverlay(() => ({ kind: 'workspaces', sessionId: selected(), purpose: 'project' })),
    openRestore: ({ project, location }) =>
      openLocalOverlay(() => ({
        kind: 'restore_project',
        sessionId: selected(),
        project,
        location,
      })),
    notifyError: (message) =>
      toast.show({ id: 'workbench.add-project-error', tone: 'danger', message }),
    onSettled: () => void refreshControls().catch(() => {}),
  });
  projectActionBusy = () =>
    projectRegistration.adding() ||
    removingProject() ||
    overlay()?.kind === 'restore_project' ||
    overlay()?.kind === 'rename_project' ||
    overlay()?.kind === 'remove_project';
  const openRenameProject = (project: AgentProject) => {
    if (!alive || connectionLost() || recovering() || projectActionBusy()) return;
    openLocalOverlay(() => ({ kind: 'rename_project', sessionId: selected(), project }));
  };
  const startRemoveProject = (target: SidebarProjectRemoveTarget) => {
    if (!alive || connectionLost() || recovering() || projectActionBusy()) return;
    if (target.kind !== 'project' || target.project.archived || target.knownSessionCount > 0) {
      openLocalOverlay(() => ({ kind: 'remove_project', sessionId: selected(), target }));
      return;
    }
    const project = target.project;
    removingProject.set(true);
    void (async () => {
      try {
        const active = await listActiveGroupSessions(host, target, nativeWorkers());
        if (!alive) return;
        if (active.length > 0) {
          openLocalOverlay(() => ({
            kind: 'remove_project',
            sessionId: selected(),
            target,
            initialSessions: active,
          }));
          return;
        }
        await archiveProject(host, project);
        if (alive) forgetProjectGroup(target.key);
        await browsing.refresh();
      } catch (reason) {
        if (alive)
          toast.show({
            id: 'workbench.project-action-error',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not remove the project.')),
          });
      } finally {
        if (alive) removingProject.set(false);
        void refreshControls().catch(() => {});
      }
    })();
  };
  const markingRead = signal(false);
  const markOneSessionRead = async (
    session: Pick<AgentSession, 'id' | 'tailMessageId'> & { revision?: number },
  ) => {
    if (!session.tailMessageId) return;
    const rollback =
      session.revision !== undefined
        ? beginOptimisticMarkRead(session.id, {
            revision: session.revision,
            tailMessageId: session.tailMessageId,
          })
        : undefined;
    let committed = false;
    try {
      const reply = await host.control('markRead', {
        sessionId: session.id,
      });
      const result = returned('markRead', reply.reply) as AgentMarkReadResult;
      if (result.kind === 'rejected') {
        throw new UiError('Read confirmation rejected: {reason}', {
          reason: result.reason,
        });
      }
      committed = true;
      batch(() => {
        rollback?.();
        applyReadSession(result.session, { expectedTailMessageId: session.tailMessageId });
      });
    } finally {
      if (!committed) rollback?.();
    }
  };
  const runMarkRead = (
    targetsInput: readonly AgentSession[],
    baka: { sessionId: string; through: number } | null,
  ) => {
    if (!alive || markingRead() || connectionLost()) return;
    const targets = targetsInput.filter((session) => !session.archived && session.tailMessageId);
    if (targets.length === 0 && !baka) return;
    markingRead.set(true);
    void (async () => {
      const tasks: Array<() => Promise<void>> = targets.map(
        (session) => () => markOneSessionRead(session),
      );
      if (baka) {
        tasks.push(async () => {
          const reply = await host.control('markBakaRead', baka);
          returned('markBakaRead', reply.reply);
        });
      }
      const firstError = await runWithConcurrency(tasks, 4, () => alive);
      if (!alive) return;
      markingRead.set(false);
      if (firstError !== null) {
        toast.show({
          id: 'workbench.mark-read-error',
          tone: 'danger',
          message: renderText(errorText(firstError, 'Could not mark conversations as read.')),
        });
      }
      void refreshControls().catch(() => {});
    })();
  };
  const markSessionsRead = (targets: readonly AgentSession[]) => {
    runMarkRead(targets, null);
  };
  const markAllRead = () => {
    if (!unreadReady()) return;
    const summary = unreadSummary();
    const bakaRow = summary.baka
      ? (notificationSessionsSource() ?? browsing.sessions()).find(
          (session) =>
            session.id === summary.baka!.sessionId && session.hasUnread && session.tailMessageId,
        )
      : undefined;
    runMarkRead(bakaRow ? [...summary.sessions, bakaRow] : summary.sessions, summary.baka);
  };
  let sidebarScrollY = 0;
  const bakaSelfSession = computed(() => {
    const bakaId = bakaSession();
    if (!bakaId) return null;
    const activeOrUnread = notificationSessionsSource() ?? bakaSelfCatalogSource();
    if (activeOrUnread) {
      return activeOrUnread.find((session) => session.id === bakaId) ?? null;
    }
    const fromFleet = effectiveFleet()?.catalog.bakaStates().get(host.rootId)?.session ?? null;
    if (fromFleet) return fromFleet;
    return browsing.filter() === 'all'
      ? (browsing.sessions().find((session) => session.id === bakaId) ?? null)
      : null;
  });
  const bakaOpenChoicesCount = () => bakaOpenChoices().length + localWaitingBakaWorkersCount();
  const browserProps: WorkspaceBrowserProps = {
    connectionLost,
    chats: () => window.chatDropTargets(),
    docked: navigationDocked,
    browsing,
    selected,
    initialScrollY: () => sidebarScrollY,
    onScrollYChange: (y) => {
      sidebarScrollY = y;
    },
    switching,
    focusRequest: browserFocus,
    focusHandled: () => browserFocus.set(false),
    attach: () => {},
    onFocusChange: (focused) => {
      browserFocused.set(focused);
    },
    close: closeSidebar,
    collapse: (sessionId) => toggleSidebar({ sessionId, expanded: true }),
    get sidebarHover() {
      return shell()?.sidebarHover;
    },
    selectSession: selectBrowsed,
    prefetchSession,
    changeSession: async (action, origin) => {
      if (action.kind === 'fork' && automationsOpen() && automationsLeaveGuard) {
        let deferred: Promise<boolean> | null = null;
        const immediate = automationsLeaveGuard(() => {
          closeAutomations();
          deferred = changeBrowsedSession(action, origin);
        });
        if (immediate && deferred) await deferred;
        return;
      }
      await changeBrowsedSession(action, origin);
    },
    create: async (workspace, expectedSessionId, label) => {
      if (automationsOpen() && automationsLeaveGuard) {
        automationsLeaveGuard(() => {
          closeAutomations();
          void create(workspace, expectedSessionId, label, { intent: 'new-chat' });
        });
        return;
      }
      closeAutomations();
      await create(workspace, expectedSessionId, label, { intent: 'new-chat' });
    },
    newConversation: (sessionId) => {
      if (isCompactViewport()) sidebarExpanded.set(false);
      invokeCommand({ id: 'new', sessionId });
    },
    importConversation: (options) => {
      if (!shell() || reloading()) return;
      const page = encodeImportSettingsPage({
        cwd: options?.cwd,
        workspacePath: options?.workspacePath,
      });
      const targetRootId = options?.rootId;
      if (targetRootId && targetRootId !== host.rootId) {
        const fleet = effectiveFleet();
        const remoteRoot = fleet?.roots().find((root) => root.rootId === targetRootId);
        if (remoteRoot && fleet?.openSettingsOn) {
          overlay.set(null);
          fleet.openSettingsOn(remoteRoot, page);
          return;
        }
      }
      open({ kind: 'settings', sessionId: selected(), page });
    },
    addProject: projectRegistration.addProject,
    addingProject: projectRegistration.adding,
    renameProject: openRenameProject,
    removeProject: startRemoveProject,
    projectActionBusy,
    openBaka: (sessionId) => {
      if (isCompactViewport()) sidebarExpanded.set(false);
      invokeCommand({ id: 'baka', sessionId });
    },
    automationsActive: automationsOpen,
    openAutomations: side ? undefined : () => openAutomations(null),
    bakaSession,
    bakaSelfSession,
    bakaActiveWorkers: bakaWorkers.activeSessions,
    bakaWorkerReceipts: bakaWorkers.receipts,
    bakaOpenChoicesCount,
    bubbledChildren,
    onSelectBubble: (bubble) => stickyBubble.set(bubble),
    selectedRoot,
    settings: (sessionId) => {
      if (shell() && !reloading()) open({ kind: 'settings', sessionId });
    },
    search: () => {
      const recall = effectiveFleet()?.recall;
      if (recall) recall.search();
      else invokeOwn('sessions');
    },
    canOpenBeside: () => !!shell()?.openBeside,
    beside: () => shell()?.besideSessionIds?.() ?? [],
    openBeside: (sessionId) => {
      const open = shell()?.openBeside;
      if (!open) return;
      const current = overlay();
      if (current?.kind === 'sessions') closeOverlay(current.instance);
      open(sessionId);
    },
    unread: unreadSummary,
    unreadReady,
    markSessionsRead,
    markAllRead,
    markingRead,
    collapsedGroups,
  };
  let wasDocked = shell()?.sidebarDocked();
  let previousWidth = windowSize().width;
  effect(() => {
    const width = windowSize().width;
    const docked = shell()?.sidebarDocked();
    const current = overlay();
    const visible = shell()?.visible() ?? false;
    if (visible && docked && current?.kind === 'sessions') {
      closeOverlay(current.instance);
      browserFocus.set(true);
    } else if (
      platform.idiom === 'terminal' &&
      visible &&
      width < previousWidth &&
      !docked &&
      wasDocked &&
      current === null &&
      browserFocused()
    ) {
      open({ kind: 'sessions', sessionId: selected() });
    }
    wasDocked = docked;
    previousWidth = width;
  });
  void refreshControls().catch(report);
  createPendingRecovery({
    pending: () => !recentKnown() && (shell()?.visible() ?? false),
    recover: async () => {
      const owner = shell();
      if (!owner?.visible()) return;
      const recent = (await host.recentWorkspaces()) as RecentWorkspace[];
      if (!alive || recentKnown() || shell() !== owner || !owner.visible()) return;
      recentWorkspaces.set(recent);
      recentKnown.set(true);
    },
  });
  createPendingRecovery({
    pending: () =>
      platform.idiom !== 'terminal' &&
      !side &&
      homeDirectory().kind === 'idle' &&
      (shell()?.visible() ?? false),
    recover: async () => {
      const owner = shell();
      if (!owner?.visible()) return;
      const homePath = await ensureHomeWorkspacePath();
      if (!alive || shell() !== owner || !owner.visible()) return;
      if (
        !taskDraft() &&
        selected() === null &&
        !pendingWorkspace() &&
        !pendingSending() &&
        !pickingWorkspaceFolder() &&
        overlay() === null &&
        homePath
      ) {
        await create({ kind: 'directory', path: homePath }, null, homePath, {
          remember: false,
        });
      }
    },
  });
  createPendingRecovery({
    pending: () => shell() !== null && (!controlsKnown() || controls().length > 0),
    blocked: () => recovering() || busy() || projectActionBusy(),
    recover: recoverControls,
  });
  effect(() => {
    const home = homeDirectory();
    if (
      !taskDraft() ||
      selected() !== null ||
      home.kind === 'idle' ||
      pendingWorkspace() ||
      pendingSending()
    )
      return;
    const path = (home.kind === 'resolved' ? home.path : null) ?? '~';
    untracked(() => void create({ kind: 'directory', path }, null, path, { remember: false }));
  });
  const connectionStatus = signal<'unknown' | 'connected' | 'missing'>('unknown');
  const noConnections = computed(() => connectionStatus() === 'missing');
  let connectionRead = 0;
  const refreshConnections = () => {
    const read = ++connectionRead;
    void (async () => {
      const result = await host.query('settings', 'connections', { kind: 'start' });
      if (!alive || read !== connectionRead || result.kind === 'changed') return;
      if (result.connections.length > 0 || result.next !== null) {
        connectionStatus.set('connected');
        return;
      }
      const external = await host.query('agent', 'externalAgents', { inspect: true });
      if (!alive || read !== connectionRead) return;
      connectionStatus.set(
        external.state.kind === 'disabled' || !external.runtimes.some((item) => item.enabled)
          ? 'missing'
          : 'connected',
      );
    })().catch(() => undefined);
  };
  refreshConnections();
  effect(() => {
    if (overlay() !== null || reloading() || !(shell()?.visible() ?? false)) return;
    runtime.source();
    refreshConnections();
  });
  const composerTarget = context.configuration.composer as UiTarget;
  const ComposerView = (input: ComposerViewInput<JSX.Element>) => {
    const presentedHandle = () =>
      resolvePresentedHandle(revealState(), selected(), poolLimit(), handles());
    const composerEmpty = () => presentedHandle()?.empty() ?? true;
    let container: ViewRef | undefined;
    let lastInset = untracked(() => {
      const current = presentedHandle();
      return {
        handle: current,
        inset: current?.inspectorInset() ?? 0,
        sideBySide: current?.inspectorSideBySide() ?? false,
      };
    });
    effect(() => {
      const current = presentedHandle();
      const next = {
        handle: current,
        inset: current?.inspectorInset() ?? 0,
        sideBySide: current?.inspectorSideBySide() ?? false,
      };
      const prev = lastInset;
      lastInset = next;
      if (
        prev.handle !== next.handle ||
        prev.sideBySide !== next.sideBySide ||
        prev.inset === next.inset ||
        platform.idiom === 'terminal' ||
        reduceMotion() ||
        !(shell()?.visible() ?? false)
      ) {
        return;
      }
      container?.animateLayout(
        resolveInspectorLayoutTransition(useResolvedTheme(), next.inset > prev.inset),
      );
    });
    return (
      <View
        ref={(node) => {
          container = node;
        }}
        style={{
          display:
            presentedHandle()?.selectingMessages() ||
            presentedHandle()?.trajectoryWideDrawerOpen?.()
              ? 'none'
              : 'flex',
          flexDirection: 'column',
          flex: composerEmpty() ? 1 : 'initial',
          flexShrink: 1,
          minHeight: 0,
          paddingRight: presentedHandle()?.inspectorInset() ?? 0,
        }}
      >
        {runtime.renderView(composerTarget, composerViewContract, input)}
      </View>
    );
  };
  const commandCandidates = computed(() =>
    runtime
      .contributions()
      .flatMap((contribution) => {
        const declaration = contribution.declaration;
        if (declaration.kind !== 'command') return [];
        return [
          {
            contribution,
            order: declaration.order,
            metadata: {
              id: contribution.key,
              title: displayText(declaration.title),
              detail: declaration.description
                ? displayText(declaration.description)
                : contribution.instance.path.join(' / '),
              trigger:
                declaration.trigger ??
                `plugin:${contribution.instance.path.join(':')}:${contribution.id}`,
              hint: declaration.hint
                ? displayText(declaration.hint)
                : declaration.shortcut
                  ? keymap.label(declaration.shortcut)
                  : undefined,
              takesArgument: declaration.takesArgument,
            },
          },
        ];
      })
      .sort((left, right) => {
        if (left.order == null) return right.order == null ? 0 : 1;
        if (right.order == null) return -1;
        return left.order - right.order;
      }),
  );
  const commands = (source: ActionContext): CommandEntry[] => {
    const expectedOwner = handle();
    const expectedRun = expectedOwner?.run() ?? null;
    return commandCandidates().flatMap<CommandEntry>(({ contribution, metadata }) => {
      if (!runtime.commandEnabled(contribution, { sessionId: source.sessionId })) return [];
      return [
        {
          ...metadata,
          async run(argument?: string) {
            if (!closeCommand(source)) return false;
            try {
              return await runtime.invoke(
                contribution,
                { sessionId: source.sessionId, argument },
                () =>
                  selected() === source.sessionId &&
                  overlay() === null &&
                  (!['stop', 'queue'].includes(contribution.id) ||
                    ownedContributions().get(contribution.id)?.key !== contribution.key ||
                    (handle() === expectedOwner && expectedOwner?.run() === expectedRun)),
              );
            } catch (reason) {
              report(reason);
              return false;
            }
          },
        },
      ];
    });
  };
  // Queue acts on the existing draft rather than consuming a slash command.
  const composerCommands = computed(() =>
    commands({ instance: null, sessionId: selected() }).filter(
      (command): command is ComposerCommand =>
        command.trigger !== undefined && command.id !== ownedContributions().get('queue')?.key,
    ),
  );
  // A side question's card offers its reactions once its answer stands and
  // nothing is being typed or sent.
  const sideAttached = signal(false);
  effect(() => {
    if (composerSession()?.run() !== null) sideAttached.set(false);
  });
  const sideSettled = () => handle()?.sideSettled?.() ?? false;
  const discardSide = async (card: ConversationCompact) => {
    const id = selected();
    if (id === null) return;
    const observed = await host.query('agent', 'observe', { sessionId: id });
    if (!(await confirmRemoval(id, id))) return;
    const removed = await control('changeSession', {
      sessionId: id,
      expectedRevision: observed.session.revision,
      action: 'remove',
    });
    if (removed.kind !== 'removed')
      throw new UiError('The side question could not be discarded: {reason}', {
        reason: removed.reason ?? removed.kind,
      });
    // A reference to it in the main draft would lead nowhere now.
    card.side?.detach(id);
    if (alive && selected() === id) card.close();
  };
  const knownSessionSources = {
    catalogs: [
      () => browsing.sessions(),
      () => waitingChildren(),
      () => bakaWorkers.sessions(),
      ...notificationCatalogs,
    ],
    bakaSessionId: () => bakaSession() ?? null,
    bakaHead: notificationBakaHead,
  };
  let leaveGeneration = 0;
  const sessionHandle: ConversationSessionHandle = {
    searchConversations: () => invokeOwn('sessions'),
    title: () =>
      automationsOpen()
        ? tr('Automations')
        : resolveSessionWindowTitle({
            selectedSessionId: selected(),
            activeHandle: handle(),
            sources: knownSessionSources,
            labels: {
              bakaTitle: tr('Baka'),
              untitledTitle: tr('Untitled conversation'),
            },
          }),
    sidebar: {
      shown: sidebarShown,
      toggle: () =>
        toggleSidebar({
          sessionId: selected(),
          expanded: sidebarShown(),
        }),
      get hover() {
        return shell()?.sidebarHover;
      },
    },
    appendToDraft(text) {
      const owner = handle();
      if (!owner?.editable()) return false;
      const draft = owner.draft();
      owner.changeDraft(draft === '' || /\s$/.test(draft) ? draft + text : `${draft} ${text}`);
      owner.focus();
      return true;
    },
    removeSessionReference(sessionId) {
      const owner = handle();
      if (!owner?.editable()) return;
      const draft = owner.draft();
      const stripped = stripSessionReference(draft, sessionId);
      if (stripped !== draft) owner.changeDraft(stripped);
    },
    hasUnsavedDraft: () => handle()?.hasUnsavedDraft() ?? false,
    async flushDraft() {
      const owner = handle();
      return owner ? owner.flushDraft() : true;
    },
    async refreshSession(sessionId) {
      const owner = handle();
      if (owner?.sessionId === sessionId) await owner.refresh();
    },
    floatingComposer: () =>
      selected() === null ? null : (
        <StageFloatingComposer
          hidden={workspace()?.editingSelection?.()}
          attachFocus={(focus) => {
            focusStageDraft = focus;
          }}
          title={() => handle()?.title() ?? tr('New conversation')}
          session={composerSession}
          stop={() => stopAction()()}
          exitFullscreen={() => resources.setFullscreen(false)}
          transcript={() => {
            const items = handle()?.recentMessages?.() ?? [];
            if (items.length === 0) return null;
            return (
              <Scroll style={{ maxHeight: 248 }}>
                <View style={{ paddingHorizontal: 8, paddingVertical: 8, gap: 12 }}>
                  <Each of={items} key={(item) => item.id}>
                    {(item) =>
                      item().role === 'user' ? (
                        <View
                          style={{
                            alignSelf: 'flex-end',
                            maxWidth: '85%',
                            paddingHorizontal: 12,
                            paddingVertical: 8,
                            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 12),
                            backgroundColor: useResolvedTheme().surfaces.group.background,
                          }}
                        >
                          <Text
                            style={{ ...bodyTextStyle(), color: useResolvedTheme().colors.text }}
                          >
                            {item().text}
                          </Text>
                        </View>
                      ) : (
                        <View style={{ paddingHorizontal: 4 }}>
                          <TextView
                            selectable
                            markdown={item().text}
                            contextMenu={textViewLinkContextMenu({ canOpen: false })}
                            onContextMenuSelect={(event) =>
                              handleTextViewLinkContextMenuSelect(event)
                            }
                            styles={{
                              root: { ...bodyTextStyle(), color: useResolvedTheme().colors.text },
                              paragraph: bodyTextStyle(),
                              link: { color: useResolvedTheme().colors.accentText },
                            }}
                          />
                        </View>
                      )
                    }
                  </Each>
                </View>
              </Scroll>
            );
          }}
        />
      ),
    revealConversation() {
      closeAutomations();
      overlay.set(null);
      if (resources.fullscreen()) resources.setFullscreen(false);
    },
    async kind(sessionId) {
      const known = untracked(() =>
        resolveKnownSessionKind(sessionId, {
          ...knownSessionSources,
          openSessionId: () => handle()?.sessionId ?? null,
        }),
      );
      if (known !== null) return known;
      const meta = (await host.query('agent', 'sessionMetadata', { sessionIds: [sessionId] }))
        .sessions[0];
      if (meta) return meta.kind;
      return (await host.query('agent', 'observe', { sessionId })).session.kind;
    },
    newDiscovery: () => handle()?.newDiscovery?.() ?? false,
    activeBakaSessionId: () => notificationBakaHead()?.activeSessionId ?? null,
    async openBaka() {
      const result = await control('openBaka', {});
      if (result.kind !== 'opened')
        throw new UiError('Baka could not be opened: {reason}', {
          reason: result.reason ?? result.kind,
        });
      if (alive) bakaSession.set(result.sessionId);
      if (result.created) await browsing.refresh();
      return result.sessionId;
    },
    openAutomations(sessionFilter = null) {
      openOwnAutomations(sessionFilter);
    },
    closeAutomations() {
      if (automationsView() !== null) automationsView.set(null);
    },
    automationsOpen,
    draftOpen: () =>
      pendingWorkspace() !== null ||
      openingDraft() > 0 ||
      pickingWorkspaceFolder() ||
      overlay()?.kind === 'workspaces',
    openDraft(workspace, label) {
      newConversationGate.cancel();
      closeAutomations();
      return create(workspace, null, label);
    },
    newConversation(options) {
      return newConversation(selected(), options);
    },
    async leave(current = () => true) {
      if (!current()) return false;
      const generation = ++leaveGeneration;
      if (
        (pendingSending() && pendingHandoff() === null) ||
        pendingCreateUncertain() ||
        (pendingHandoff() === selected() && pendingHandoff() !== null)
      )
        return false;
      const owner = handle();
      const origin = selected();
      const originalOverlay = overlay();
      const visible = shell()?.visible();
      const stage = workspace();
      const canLeave = () =>
        alive &&
        generation === leaveGeneration &&
        current() &&
        handle() === owner &&
        selected() === origin &&
        overlay() === originalOverlay &&
        workspace() === stage &&
        shell()?.visible() === visible;
      let shouldCloseAutomations = false;
      if (automationsOpen() && automationsLeaveGuard) {
        if (!(await confirmAutomationsLeave())) return false;
        shouldCloseAutomations = true;
      }
      await pendingIntake();
      if (!canLeave()) return false;
      if (owner) {
        if (owner.needsLeaveFlush()) {
          if (!(await owner.flushDraft())) return false;
        } else {
          void owner.captureScrollPosition();
          owner.flushDraftBackground();
        }
      }
      if (!canLeave()) return false;
      if (
        origin &&
        stage?.confirmLeaveSession &&
        !(await stage.confirmLeaveSession(origin, canLeave))
      )
        return false;
      if (!canLeave()) return false;
      if (shouldCloseAutomations) closeAutomations();
      return true;
    },
  };
  const computerSource = computed<ComputerFrameSource | null>(() => {
    const sessionId = selected();
    const service = context.services.computer?.[0];
    if (
      !desktopAvailable ||
      !platform.desktop ||
      platform.idiom === 'terminal' ||
      !sessionId ||
      !service
    )
      return null;
    return {
      sessionId,
      service,
      subscribe: () =>
        service.subscribe('watchStage', { sessionId }) as Promise<UiSubscription<ComputerSnapshot>>,
    };
  });
  const mainWindow =
    desktopAvailable && platform.desktop && platform.idiom !== 'terminal' ? currentWindow() : null;
  const computerVisible = computed(() => {
    const state = mainWindow?.state();
    const surface = shell();
    return (
      platform.desktop &&
      platform.idiom !== 'terminal' &&
      state?.visible === true &&
      !state.minimized &&
      !automationsOpen() &&
      !reloading() &&
      (surface?.paneVisible?.() ?? surface?.visible() ?? false)
    );
  });
  const computer = createComputerStage({
    source: computerSource,
    visible: computerVisible,
    report: (reason) => console.warn('Computer Stage:', reason),
  });
  const selectionAskMode = (): SelectionAskMode => {
    const owner = handle();
    return owner && owner.sessionId === selected() ? owner.selectionAskMode() : 'unavailable';
  };
  const deliverPrompt = (input: {
    text?: string;
    quotes?: QuoteRef[];
    files?: readonly { readonly name: string; readonly mime: string; readonly data: Uint8Array }[];
    mode: 'insert' | 'send';
  }): boolean => {
    const owner = handle();
    const sid = selected();
    if (!owner || !sid || !owner.editable()) return false;
    const text = input.text ?? '';
    const quoteList = input.quotes ?? [];
    const fileList = input.files ?? [];
    if (input.mode === 'insert') {
      if (quoteList.length > 0 && !owner.addDraftQuotes(quoteList)) return false;
      if (fileList.length > 0) {
        owner.attachments.observeIntake(
          owner.attachments.client.beginIntake({
            kind: 'paste',
            uris: [],
            files: fileList.map((f) => ({ name: f.name, mime: f.mime, data: f.data })),
          }),
        );
      }
      if (text) {
        const prev = owner.draft();
        const sep =
          prev.length === 0 || prev.endsWith('\n\n') ? '' : prev.endsWith('\n') ? '\n' : '\n\n';
        owner.changeDraft(prev + sep + text);
      }
      if (resources.fullscreen() && focusStageDraft) focusStageDraft();
      else owner.focus();
      return true;
    }
    if (!owner.connected()) return false;
    return (
      owner.sendExternalPrompt(quoteList.length > 0 ? { text, quotes: quoteList } : text) === 'sent'
    );
  };
  if (!side && platform.idiom !== 'terminal') {
    let restored = false;
    effect(() => {
      const sessionId = selected();
      if (!sessionId || !workspace() || panelWork()?.panel.current() !== 'stage') return;
      untracked(() => {
        if (!resources.shown()) resources.toggleStage({ sessionId });
      });
    });
    effect(() => {
      const sessionId = selected();
      if (
        !sessionId ||
        !workspace() ||
        !shell()?.visible() ||
        reloading() ||
        automationsOpen() ||
        (isCompactViewport() && sidebarExpanded())
      )
        return;
      if (!restored) {
        restored = true;
        untracked(() => {
          if (
            !panelWork() &&
            canDockPreview() &&
            sidebarPreferences.stage.value().open &&
            !resources.shown()
          )
            resources.openLaunchpad({ sessionId });
        });
      }
      if (overlay() || hasOpenModalSurface() || workspace()?.modalSuppressed()) return;
      return keymap.bind(
        stageShortcut,
        () => {
          const panel = panelWork()?.panel;
          if (!panel) resources.toggleStage({ sessionId });
          else if (panel.current() === 'stage') panel.close();
          else panel.select('stage');
        },
        {
          when: 'always',
          overFocused: true,
        },
      );
    });
  }
  const previewHandle = {
    shown: () => !automationsOpen() && resources.shown(),
    stageShown: () => resources.shown(),
    confirmLeaveSession: (id: string, current?: () => boolean) =>
      workspace()?.confirmLeaveSession?.(id, current) ?? Promise.resolve(true),
    selectionConversation: () => workspace()?.selectionConversation?.() ?? null,
    fullscreen: resources.fullscreen,
    setFullscreen: resources.setFullscreen,
    async leaveAutomations(beforeConfirm?: () => void) {
      if (!automationsOpen()) return true;
      beforeConfirm?.();
      if (!(await confirmAutomationsLeave())) return false;
      closeAutomations();
      return true;
    },
    workspaceState(): 'loading' | 'ready' | 'unavailable' {
      const view = runtime.viewState?.(
        context.configuration.workspace as UiTarget,
        workspaceViewContract,
      );
      if (view === 'unavailable') return 'unavailable';
      if (view === 'loading') return 'loading';
      if (workspace() !== null) {
        return runtime.hasStageHandler() ? 'ready' : 'unavailable';
      }
      return 'loading';
    },
    hide: () => workspace()?.hide(),
    close: () => workspace()?.close(),
    focused: resources.focused,
    modalSuppressed: () => workspace()?.modalSuppressed() ?? false,
  };
  return {
    sessionId: selected,
    forwardTarget(id: string): ForwardTarget | 'busy' | null {
      const owner = handles().get(id);
      if (!owner) return selected() === id || hotPool().mounted.includes(id) ? 'busy' : null;
      if (!owner.canReceiveForward()) return 'busy';
      return {
        forwardDraftQuotes: owner.forwardDraftQuotes,
        focus: () => {
          if (selected() === id) owner.focus();
          else void switchSession(id);
        },
      };
    },
    viewing,
    fileDropTarget,
    chatDropTarget,
    selectionAskMode,
    deliverPrompt,
    focused: paneFocused,
    command: invokeOwn,
    browsing,
    bakaSession,
    sessionHandle,
    navigation(input: ConversationNavigationInput<JSX.Element>) {
      if (navigationShell() !== input.shell) navigationShell.set(input.shell);
      if (shell() === null) bind(input.shell);
      const nextFleet = (input.fleet ?? input.shell.fleet) as WorkspaceBrowserProps['fleet'];
      if (navigationFleet() !== nextFleet) navigationFleet.set(nextFleet);
      return (
        <WorkspaceBrowser
          {...browserProps}
          visible={() => navigationShell()?.visible() ?? true}
          active={() => (navigationShell()?.visible() ?? false) && !hasOpenModalSurface()}
          fleet={nextFleet}
          pinSidebar={input.pinSidebar}
        />
      );
    },
    preview(input: ConversationPreviewInput) {
      bind(input.shell);
      input.attach(previewHandle);
      const workspaceView = () =>
        runtime.renderView(
          context.configuration.workspace as UiTarget,
          workspaceViewContract,
          {
            get stagePanel() {
              return stagePanel();
            },
            sessions: window.sessions,
            fileDropTarget: window.fileDropTarget,
            directory: (id) => {
              const found = browsing.sessions().find((session) => session.id === id);
              return found?.workspace.worktree?.directory ?? found?.workspace.path;
            },
            bakaSession: () => bakaSession() ?? null,
            hideWorkspaceTools: (id) => Boolean(bakaSession()) && id === bakaSession(),
            selectionAskMode: window.selectionAskMode,
            prompt: (id, action) => window.prompt?.(id, action) ?? false,
            blocked: () => reloading() || !(shell()?.visible() ?? false),
            get sidebarDocked() {
              return navigationDocked();
            },
            get docked() {
              return input.docked;
            },
            get surface() {
              return input.surface;
            },
            report,
            attach: (next) => {
              if (workspace() !== next) workspace.set(next);
            },
          },
          {
            get loading() {
              return input.surface !== 'overlays';
            },
          },
        );
      if (input.surface !== 'pane') return workspaceView();
      return (
        <If when={panelWork()} else={workspaceView()}>
          {(current) => {
            const work = current();
            return (
              <BakaPanel
                work={work}
                docked={input.docked}
                fullscreen={resources.fullscreen()}
                visible={() => shell()?.visible() ?? true}
                newDiscovery={handle()?.newDiscovery?.() ?? false}
                discovery={(header) => (
                  <DiscoveryWorkspace
                    host={host}
                    sessionId={work.sessionId()!}
                    header={header}
                    attach={work.panel.guard}
                    close={work.panel.dismiss}
                    openWorker={(id) => void input.shell.openSession(id)}
                    chooseModel={() => input.shell.openSettings(undefined, 'connections')}
                  />
                )}
                details={() => (
                  <Each of={handle() ? [handle()!] : []} key={(owner) => owner}>
                    {(owner) => owner().details()}
                  </Each>
                )}
              >
                {workspaceView()}
              </BakaPanel>
            );
          }}
        </If>
      );
    },
    session(input: ConversationSessionInput) {
      const nextLimit = hotSessionPoolLimit(platform.idiom, input.compact !== undefined);
      if (untracked(poolLimit) !== nextLimit) poolLimit.set(nextLimit);
      if (input.firstMessage !== undefined)
        prefills.set(input.shell.sessionId()!, {
          text: input.firstMessage,
          send: true,
          quotes: input.firstQuotes,
        });
      bind(input.shell);
      input.attach(sessionHandle);
      const capsule = computed(() => {
        const work = !input.compact && panelWork();
        return work ? bakaCapsuleLayout(work, host.rootId) : null;
      });
      const capsuleActions = computed(() => {
        if (!capsule() || automationsOpen() || holdingPrevious()) return null;
        if (
          !paneVisible() &&
          !(overlay() === null && input.shell.visible() && panelWork()?.panel.floating())
        )
          return null;
        return handle()?.bakaCapsule() ?? null;
      });
      const notes = () => {
        const stage = runtime.stageForScheme('note');
        const panel = panelWork()?.panel;
        return panel && stage && runtime.hasStageHandler()
          ? () =>
              panel.navigate(() => {
                runtime.openStage(
                  { path: stage.instance.path, id: stage.id },
                  { sessionId: selected() },
                );
              })
          : undefined;
      };
      // Route transient action feedback, fork banner, and recovered-fork CTA to Mode A Toasts.
      // Scope IDs per mounted pane so closing a split pane never dismisses the main pane's toast.
      const toastOwner = nextConversationToastOwner++;
      const statusToastId = `conversation.${toastOwner}.status`;
      const forkToastId = `conversation.${toastOwner}.fork-notice`;
      const recoveredToastId = `conversation.${toastOwner}.recovered-fork`;

      let lastStatus = '';
      effect(() => {
        const message = !connectionLost() ? status() : '';
        if (!message) {
          lastStatus = '';
          return;
        }
        if (message === lastStatus) return;
        lastStatus = message;
        toast.show({ id: statusToastId, tone: 'info', message });
      });

      let shownForkId: string | null = null;
      effect(() => {
        const currentFork = forkNotice();
        const currentId = selected();
        if (!currentFork || currentFork.id !== currentId || connectionLost()) {
          if (shownForkId !== null) {
            shownForkId = null;
            toast.dismiss(forkToastId);
          }
          return;
        }
        if (shownForkId === currentFork.id) return;
        shownForkId = currentFork.id;
        toast.show({
          id: forkToastId,
          tone: 'info',
          message: tr('This is a fork of {title}. The original conversation is unchanged.', {
            title: currentFork.title,
          }),
          actions: [
            {
              label: tr('Back to original'),
              primary: true,
              dismissOnPress: false,
              onPress: () => {
                void openBrowsed({ id: currentFork.source, origin: selected() }).then((opened) => {
                  if (opened === true && alive && forkNotice()?.id === currentFork.id) {
                    forkNotice.set(null);
                  }
                });
              },
            },
          ],
        });
      });

      let shownRecoveredId: string | null = null;
      effect(() => {
        const recovered = recoveredFork();
        if (!recovered) {
          if (shownRecoveredId !== null) {
            shownRecoveredId = null;
            toast.dismiss(recoveredToastId);
          }
          return;
        }
        if (shownRecoveredId === recovered.id) return;
        shownRecoveredId = recovered.id;
        toast.show({
          id: recoveredToastId,
          tone: 'info',
          persistent: true,
          dismissible: true,
          message: `${tr('Open recovered fork')} · ${recovered.title}`,
          actions: [
            {
              label: tr('Open'),
              primary: true,
              dismissOnPress: false,
              onPress: () => {
                void openBrowsed({ id: recovered.id, origin: selected() }).then((opened) => {
                  if (opened === true && alive && recoveredFork()?.id === recovered.id) {
                    recoveredFork.set(null);
                  }
                });
              },
            },
          ],
        });
      });

      cleanup(() => {
        if (lastStatus) toast.dismiss(statusToastId);
        if (shownForkId !== null) toast.dismiss(forkToastId);
        if (shownRecoveredId !== null) toast.dismiss(recoveredToastId);
      });

      const shelfStatus = (): ComposerShelfStatus | null => {
        if (connectionLost() || appUpdater.isInstalling()) return null;
        const current = handle();
        const retryMeta = current?.attachmentMetadataFailed()
          ? {
              label: tr('Retry attachment metadata'),
              onPress: () => current.retryAttachmentMetadata(),
            }
          : undefined;
        if (
          !current &&
          error.permissionDenied() &&
          hasSystemPermissionsPage(platform) &&
          shell()?.openSettings
        ) {
          return {
            tone: 'danger',
            message: tr('permissionSettings.fileDenied'),
            action: {
              label: tr('desktopLeases.openSystemPermissions'),
              onPress: () => shell()?.openSettings(undefined, 'system-permissions'),
            },
            onDismiss: () => error.set(''),
          };
        }
        if ((current?.connected() ?? true) && error()) {
          return {
            tone: 'danger',
            message: error(),
            action: retryMeta,
            onDismiss: () => error.set(''),
          };
        }
        if (!current) return null;
        const transcriptError = current.transcriptError();
        if (transcriptError !== null) {
          return {
            tone: 'warning',
            message: transcriptError,
            action: {
              label: tr('Retry'),
              primary: true,
              onPress: () => current.reconnect(),
            },
            secondaryAction: retryMeta,
          };
        }
        const waitMessage = current.executionWaitMessage();
        if (waitMessage) {
          return {
            tone: 'info',
            message: waitMessage,
            action: retryMeta,
          };
        }
        if (retryMeta) {
          return {
            tone: 'warning',
            message: tr('Could not load attachments.'),
            action: { ...retryMeta, primary: true },
          };
        }
        return null;
      };

      const request = (
        <View style={{ minHeight: 0, flexShrink: 1 }}>
          <If when={sessionWorkspaceUi().showWorkspaceUnavailableBanner}>
            <InlineCallout
              tone="warning"
              message={tr('The workspace for this task is unavailable.')}
              action={{
                label: tr('Choose workspace'),
                primary: true,
                onPress: () => {
                  const owner = handle();
                  if (owner) void chooseSessionWorkspace(owner);
                },
              }}
              style={{ marginBottom: 8 }}
            />
          </If>
          <If when={selected() === null && taskIssue()}>
            <InlineCallout tone="warning" message={taskIssue()!} style={{ marginBottom: 8 }} />
          </If>
          <If when={selected() === null && Boolean(workspaceError())}>
            <InlineCallout
              tone="warning"
              message={tr('Folder unavailable')}
              detail={workspaceError()}
              action={{
                label: tr('Choose another folder…'),
                primary: true,
                onPress: inputAction(() => recentOpen.set(true), null),
              }}
              secondaryAction={{
                label: tr('Retry folder'),
                onPress: inputAction(() => {
                  void checkWorkspace();
                }, null),
              }}
              style={{ marginBottom: 8 }}
            />
          </If>
          <Each<ConversationHandle>
            of={handle() ? [handle()!] : []}
            key={(owner: ConversationHandle) => owner.sessionId}
          >
            {(item) => {
              const owner = item();
              return (
                <View
                  onFocusIn={() => requestFocused.set(true)}
                  onFocusOut={() => requestFocused.set(false)}
                  style={{ minHeight: 0, flexShrink: 1, gap: 8 }}
                >
                  <Each
                    of={owner.interactions().entries.slice(0, 1)}
                    key={(entry) => entry.requestId}
                  >
                    {(entry) => (
                      <InteractionComposer
                        sessionId={owner.sessionId}
                        requestId={entry().requestId}
                        control={control}
                        openBeside={shell()?.openBeside}
                        focusComposer={focusComposer}
                        confirming={() =>
                          connectionLost() ||
                          !owner.connected() ||
                          !controlsKnown() ||
                          isControlActive('respond', {
                            sessionId: owner.sessionId,
                            requestId: entry().requestId,
                          })
                        }
                      />
                    )}
                  </Each>
                  <If when={input.compact !== undefined}>
                    <ProjectMcp owner={owner.projectMcp} />
                  </If>
                </View>
              );
            }}
          </Each>
          <If when={input.compact !== undefined && shelfStatus() !== null}>
            <InlineCallout
              tone={shelfStatus()!.tone}
              message={shelfStatus()!.message}
              detail={shelfStatus()!.detail}
              action={shelfStatus()!.action}
              secondaryAction={shelfStatus()!.secondaryAction}
              onDismiss={shelfStatus()!.onDismiss}
              style={{ marginTop: 6 }}
            />
          </If>
        </View>
      );
      effect(() => {
        if (!paneFocused() || !(shell()?.visible() ?? false) || hasOpenModalSurface()) return;
        const cleanups: (() => void)[] = [];
        if (!input.compact) {
          cleanups.push(
            keymap.bind(
              'mod+[',
              () => {
                backFromConversation();
              },
              { when: 'always' },
            ),
            keymap.bind(
              'mod+]',
              () => {
                if (overlay() === null) handle()?.stepSibling?.(1);
              },
              { when: 'always' },
            ),
          );
          if (side) {
            bindKeys(undefined, cleanups);
            // Register pane-level fallback first and transcript notEditing turn
            // navigation second inside the same effect so priority never depends
            // on focus entry order.
            cleanups.push(
              keymap.bind('alt+up', () => invokeOwn('history-focus'), { when: 'always' }),
              keymap.bind('alt+down', () => invokeOwn('activity-focus'), { when: 'always' }),
            );
          }
          if (transcriptNavActive()) {
            cleanups.push(
              keymap.bind(
                {
                  'alt+up': () => handle()?.navigateAdjacentTurn(-1),
                  'alt+down': () => handle()?.navigateAdjacentTurn(1),
                },
                { when: 'notEditing' },
              ),
            );
          }
        } else if (side && !requestFocused()) {
          cleanups.push(
            keymap.bind(
              'escape',
              () => {
                if (overlay() !== null) return;
                if (handle()?.run() != null) stopAction()();
                else input.compact!.close();
              },
              { when: 'always' },
            ),
          );
        }
        return () => {
          for (const unbind of cleanups) unbind();
        };
      });
      let previousInset = untracked(() => capsule()?.inset);
      effect(() => {
        const inset = capsule()?.inset;
        const before = previousInset;
        previousInset = inset;
        if (before && inset && before !== inset && capsuleActions() && !reduceMotion())
          pane?.animateLayout(resolveInspectorLayoutTransition(useResolvedTheme(), inset > before));
      });
      return (
        <viewRuntimeContext.Provider value={runtime}>
          <View
            ref={(node) => {
              pane = node;
            }}
            onFocusIn={() => paneFocused.set(true)}
            onFocusOut={() => paneFocused.set(false)}
            onFileDrop={(event) => {
              fileDragging.set(false);
              dropFiles?.(event);
            }}
            onFileDragEnter={() => fileDragging.set(true)}
            onFileDragLeave={() => fileDragging.set(false)}
            style={
              input.compact
                ? { flexShrink: 1, minHeight: 0 }
                : { flex: 1, minHeight: 0, position: 'relative' }
            }
          >
            <If when={input.compact === undefined}>
              <View
                onLayout={({ bounds }) => {
                  const prev = computerViewport();
                  if (prev.width !== bounds.size.width || prev.height !== bounds.size.height) {
                    computerViewport.set(bounds.size);
                  }
                }}
                style={{
                  position: 'absolute',
                  top: 32,
                  bottom: 0,
                  left: 0,
                  right: 0,
                  zIndex: 10,
                  pointerEvents: 'box-none',
                }}
              >
                <ComputerStageView
                  controller={computer}
                  source={computerSource}
                  visible={computerVisible}
                  needsAttention={() => (handle()?.interactions().entries.length ?? 0) > 0}
                  viewport={computerViewport()}
                  report={(reason) => console.warn('Computer Stage:', reason)}
                />
              </View>
            </If>
            <If when={capsuleActions()}>
              <BakaCapsule
                layout={capsule()!}
                selfSession={bakaSelfSession()}
                openChoiceCount={bakaOpenChoicesCount()}
                rootId={host.rootId}
                work={effectiveFleet()!.bakaWorkbench!}
                fleet={effectiveFleet()!}
                chat={capsuleActions()!}
                inspectorInset={handle()!.inspectorInset()}
                sidebarDocked={navigationDocked()}
                memory={() => open({ kind: 'settings', sessionId: selected(), page: 'memory' })}
                notes={notes()}
                restart={restartBaka}
              />
            </If>
            <If when={input.compact?.side !== undefined}>
              <SideHeader
                title={() => {
                  const title = handle()?.title() ?? '';
                  return title === selected() ? '' : title;
                }}
                expand={input.compact!.expand}
                close={input.compact!.close}
              />
            </If>
            <If when={input.compact !== undefined && input.compact.side === undefined}>
              <CompactComposer
                session={composerSession}
                stop={() => stopAction()()}
                expand={input.compact!.expand}
                chooseModel={() => shell()?.openSettings(undefined, 'connections')}
                attach={(node) => {
                  compactInput = node;
                }}
              />
              <If when={pinnedBakaTemplates().length > 0}>
                <View style={{ paddingHorizontal: 12 }}>
                  <BakaComposerActions
                    pinnedTemplates={pinnedBakaTemplates}
                    onActivatePinnedTemplate={activatePinnedPrompt}
                    canSendPinnedTemplate={canSendPinnedPrompt}
                    canInsertPinnedTemplate={canInsertPinnedPrompt}
                    pinnedSendBlockMessage={pinnedSendBlockMessage}
                  />
                </View>
              </If>
            </If>
            <View
              style={
                input.compact
                  ? { flexShrink: 1, minHeight: 0 }
                  : {
                      flex: 1,
                      flexDirection: 'column',
                      minHeight: 0,
                      display: automationsOpen() ? 'none' : 'flex',
                    }
              }
            >
              <If when={selected() === null && input.compact === undefined}>
                <View>
                  <Header
                    title=""
                    commands={inputAction(invokeCommand, {
                      id: 'commands',
                      sessionId: null,
                    })}
                    browser={browserHeader(null)}
                  />
                </View>
              </If>
              {(() => {
                const usePool =
                  hotSessionPoolLimit(platform.idiom, input.compact !== undefined) > 1;
                const renderConversation = (id: () => string) => (
                  <Conversation
                    chooseModel={() => open({ kind: 'models', sessionId: id() })}
                    openRecall={(initialQuery) =>
                      open({
                        kind: 'search',
                        sessionId: id(),
                        within: false,
                        initialQuery,
                      })
                    }
                    openAutomations={side ? undefined : (sessionId) => openAutomations(sessionId)}
                    bakaPanel={id() === selected() ? panelWork()?.panel : undefined}
                    bakaCapsuleInset={capsule()?.inset}
                    bakaHeaderSlot={
                      side || input.compact !== undefined || capsule()
                        ? undefined
                        : () => {
                            const fleet = effectiveFleet();
                            if (
                              !isBakaSession() ||
                              !fleet?.openBakaOn ||
                              (fleet.roots().length <= 1 && fleet.wslEnvs().length === 0)
                            ) {
                              return undefined;
                            }
                            return (
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 8,
                                  minWidth: 0,
                                }}
                              >
                                <Text
                                  style={[
                                    {
                                      color: useResolvedTheme().colors.text,
                                      flexShrink: 1,
                                      minWidth: 0,
                                      fontWeight:
                                        platform.idiom === 'terminal'
                                          ? FONT_WEIGHTS.medium
                                          : FONT_WEIGHTS.semibold,
                                    },
                                    { numberOfLines: 1, textOverflow: 'ellipsis' },
                                  ]}
                                >
                                  {tr('Baka')}
                                </Text>
                                <ComputerSwitcher
                                  title={tr('Baka')}
                                  testID="baka-computer-switcher"
                                  roots={() => effectiveFleet()?.roots() ?? []}
                                  wslEnvs={() => effectiveFleet()?.wslEnvs() ?? []}
                                  activeRootId={() => host.rootId}
                                  activatingDistro={() =>
                                    effectiveFleet()?.activatingBakaWsl?.() ?? null
                                  }
                                  onSelectRoot={(nextRootId) =>
                                    effectiveFleet()?.openBakaOn?.(nextRootId)
                                  }
                                  onActivateWsl={(distro) =>
                                    effectiveFleet()?.activateWslForBaka?.(distro)
                                  }
                                  badgeForRoot={(candidateRootId) => {
                                    const currentFleet = effectiveFleet();
                                    if (!currentFleet) return null;
                                    if (candidateRootId === host.rootId) {
                                      if (unreadSummary().baka !== null) return 'unread';
                                      return bakaWorkers
                                        .sessions()
                                        .some((s) => !s.archived && s.activity !== 'idle')
                                        ? 'active'
                                        : null;
                                    }
                                    const baka = currentFleet.catalog
                                      .bakaStates()
                                      .get(candidateRootId);
                                    if (!baka) return null;
                                    if (baka.unread) return 'unread';
                                    return baka.workers.some(
                                      (s) => !s.archived && s.activity !== 'idle',
                                    )
                                      ? 'active'
                                      : null;
                                  }}
                                />
                              </View>
                            );
                          }
                    }
                    compact={input.compact !== undefined}
                    forwardDestinations={{
                      projects: browsing.projects,
                      bakaSession,
                      target: window.forwardTarget,
                      create: createForwardSession,
                      open: (sessionId) => void switchSession(sessionId),
                    }}
                    side={input.compact?.side !== undefined}
                    onTurnNavActive={(active) => setTurnNavActive(id(), active)}
                    askBeside={shell()?.askBeside}
                    openSideQuestion={shell()?.openSideQuestion}
                    sideQuestionId={shell()?.sideQuestionId}
                    pendingSideQuotes={shell()?.pendingSideQuotes}
                    client={host.session(id())}
                    connectionLost={connectionLost}
                    bakaSession={bakaSession}
                    bakaChoiceActions={bakaChoiceActions}
                    bakaOpenChoices={() => (id() === bakaSession() ? bakaOpenChoices() : [])}
                    onBakaChoiceSettled={(sequence, choiceId) =>
                      markBakaChoiceSettled(id(), sequence, choiceId)
                    }
                    historyCache={historyCache}
                    staging={() =>
                      usePool && sessionSlotPresentation(revealState(), id()) === 'staging'
                    }
                    onVisualReady={markSessionVisualReady}
                    onMarkReadStart={beginOptimisticMarkRead}
                    onSessionRead={applyReadSession}
                    visible={() =>
                      (usePool
                        ? revealState().presented === id() && selected() === id()
                        : selected() === id()) &&
                      paneVisible() &&
                      !automationsOpen()
                    }
                    foreground={foreground}
                    control={control}
                    continuationPending={() =>
                      !controlsKnown() ||
                      controls().some(
                        (original) =>
                          original.method === 'continueRun' && original.sessionId === id(),
                      )
                    }
                    fork={async (action) => {
                      await changeBrowsedSession(action, id());
                    }}
                    changeSession={async (action) => {
                      await changeBrowsedSession(action, id());
                    }}
                    sessionActionBusy={() => switching() || isRevisionControlActive(id())}
                    openBeside={shell()?.openBeside}
                    besideSessionIds={() => shell()?.besideSessionIds?.() ?? []}
                    regenerate={
                      input.compact?.side !== undefined
                        ? undefined
                        : (action, text) => changeBrowsedSession(action, id(), { text, send: true })
                    }
                    firstMessage={() => {
                      const prefill = prefills.get(id());
                      if (!prefill?.send) return null;
                      return {
                        text: prefill.text,
                        quotes: prefill.quotes,
                        files: prefill.files?.map((file) => {
                          const meta = file.metadata() as { name: string; bytes: number };
                          return {
                            name: meta.name,
                            bytes: meta.bytes,
                            image: Boolean(file.imageUri()),
                          };
                        }),
                      };
                    }}
                    takePrefill={(available: boolean) => {
                      const prefill = prefills.get(id()) ?? null;
                      prefills.delete(id());
                      const current = submission();
                      const handoff =
                        current.kind === 'handing_off' && current.sessionId === id()
                          ? current
                          : null;
                      if (!available) {
                        if (handoff) {
                          submission.set({ kind: 'idle' });
                          if (handoff.attempt.slot === task)
                            effectiveFleet()!.bakaWorkbench!.newTask();
                          else void shell()!.openSession(null).catch(report);
                        }
                        if (prefill)
                          report(
                            new UiError(
                              'The draft changed before confirmation. Send again to confirm it.',
                            ),
                          );
                        return null;
                      }
                      if (handoff) {
                        handoff.attempt.slot.set(null);
                        submission.set(
                          handoff.task === 'pending'
                            ? { kind: 'finishing', attempt: handoff.attempt }
                            : { kind: 'idle' },
                        );
                      }
                      return prefill;
                    }}
                    commands={inputAction(invokeCommand, {
                      id: 'commands',
                      sessionId: id(),
                    })}
                    browser={() => browserHeader(id())}
                    files={
                      workspace()
                        ? inputAction(invokeCommand, {
                            id: 'files',
                            sessionId: id(),
                          })
                        : undefined
                    }
                    toggleFiles={
                      workspace()
                        ? inputAction(resources.toggleFiles, {
                            sessionId: id(),
                          })
                        : undefined
                    }
                    filesOpen={() => Boolean(workspace()) && resources.filesOpen(id())}
                    changes={
                      workspace()
                        ? inputAction(resources.openChanges, {
                            sessionId: id(),
                          })
                        : undefined
                    }
                    stage={() =>
                      workspace()
                        ? {
                            open: resources.shown(),
                            toggle: () => resources.toggleStage({ sessionId: id() }),
                          }
                        : undefined
                    }
                    activeWorktree={() => resources.activeWorktree(id())}
                    selectWorktree={(worktreePath) =>
                      resources.selectWorktree({ sessionId: id(), worktreePath })
                    }
                    sources={() => resources.sources(id())}
                    openChangesWithWorktree={
                      workspace()
                        ? (worktreePath) => resources.openChanges({ sessionId: id(), worktreePath })
                        : undefined
                    }
                    openLaunchpad={
                      workspace() ? () => resources.openLaunchpad({ sessionId: id() }) : undefined
                    }
                    openPullRequest={
                      workspace()
                        ? (target) => resources.openPullRequest({ sessionId: id(), ...target })
                        : undefined
                    }
                    openRole={(role, backend) =>
                      open({ kind: 'role', sessionId: id(), role, backend })
                    }
                    filesOpener={(node) => resources.attachOpener(id(), node)}
                    activeStageContext={() =>
                      previewHandle.shown() && !stagePanel()?.hidden()
                        ? (workspace()?.activeContext?.(id()) ?? null)
                        : null
                    }
                    previewImage={previewImage}
                    openAttachment={openAttachment}
                    previewTerminal={(ref, restoreFocus) =>
                      previewTerminal(id(), ref, restoreFocus)
                    }
                    openLink={(target, restoreFocus, source) =>
                      openLink(id(), target, restoreFocus, source)
                    }
                    rootName={(id) => roomRootLabel(shell()?.roomDirectory?.roots() ?? [], id)}
                    knownSession={(sessionId) =>
                      findKnownSession(sessionId, [
                        browsing.sessions(),
                        browsing.groupedSessions(),
                        waitingChildren(),
                        notificationSessionsSource(),
                        bakaSelfCatalogSource(),
                      ])
                    }
                    openSessionBeside={
                      shell()?.openBeside ??
                      (side
                        ? (sessionId) => {
                            void shell()?.openSession(sessionId).catch(report);
                          }
                        : undefined)
                    }
                    openSessionHere={(sessionId) => {
                      void shell()?.openSession(sessionId).catch(report);
                    }}
                    openHomeRoom={
                      side || !effectiveFleet()
                        ? undefined
                        : (sessionId) =>
                            effectiveFleet()?.openSession({
                              rootId: host.rootId,
                              sessionId,
                              kind: 'room',
                            })
                    }
                    focusComposer={focusComposer}
                    stopAction={stopAction}
                    restartBaka={restartBaka}
                    attach={(next) => {
                      const updated = new Map(untracked(handles));
                      updated.set(next.sessionId, next);
                      handles.set(updated);
                      const request = pendingReveal;
                      if (request !== null && request.sessionId === next.sessionId) {
                        pendingReveal = null;
                        void next
                          .reveal(request.anchor, request.current)
                          .then(request.resolve, request.reject);
                      }
                    }}
                    detach={(previous) => {
                      const current = untracked(handles);
                      if (current.get(previous.sessionId) === previous) {
                        const updated = new Map(current);
                        updated.delete(previous.sessionId);
                        handles.set(updated);
                      }
                    }}
                  />
                );
                if (!usePool) {
                  return (
                    <Each of={selected() ? [selected()!] : []} key={(id: string) => id}>
                      {(id) => renderConversation(id)}
                    </Each>
                  );
                }
                const presentedEmpty = () => {
                  const presented = revealState().presented;
                  if (presented === null) return true;
                  return handles().get(presented)?.empty() ?? false;
                };
                return (
                  <View
                    style={{
                      position: 'relative',
                      flex: selected() !== null && !presentedEmpty() ? 1 : 0,
                      flexBasis: 'auto',
                      flexShrink: 0,
                      minHeight: 0,
                      display: selected() !== null ? 'flex' : 'none',
                      flexDirection: 'column',
                    }}
                  >
                    <Each of={hotPool().mounted} key={(id: string) => id}>
                      {(id) => {
                        const slot = () => sessionSlotPresentation(revealState(), id());
                        return (
                          <View
                            style={
                              slot() === 'visible'
                                ? {
                                    flex: presentedEmpty() ? 0 : 1,
                                    flexBasis: 'auto',
                                    flexShrink: 0,
                                    minHeight: 0,
                                    display: 'flex',
                                    flexDirection: 'column',
                                  }
                                : slot() === 'staging'
                                  ? {
                                      position: 'absolute',
                                      top: 0,
                                      right: 0,
                                      bottom: 0,
                                      left: 0,
                                      display: 'flex',
                                      flexDirection: 'column',
                                      opacity: 0,
                                      pointerEvents: 'none',
                                    }
                                  : { display: 'none' }
                            }
                          >
                            {renderConversation(id)}
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                );
              })()}
              <If when={input.compact !== undefined}>{request}</If>
              <If when={input.compact?.side !== undefined}>
                <If when={sideSettled()}>
                  <SideReactions
                    followUp={(item) => {
                      const owner = handle();
                      if (!owner || owner.sendBlock()) return false;
                      if (owner.submitFollowUp) return owner.submitFollowUp(item.message);
                      owner.submit({ text: item.message });
                      return true;
                    }}
                    attached={sideAttached}
                    attach={() => {
                      const id = selected();
                      if (id === null) return;
                      if (
                        input.compact!.side!.attach(
                          `${sessionInvocation({ id, title: handle()?.title() ?? '', kind: 'agent' })} `,
                        )
                      )
                        sideAttached.set(true);
                    }}
                    resolve={input.compact!.close}
                    archive={() => void discardSide(input.compact!).catch(report)}
                  />
                </If>
                <SideComposer
                  session={composerSession}
                  stop={() => stopAction()()}
                  attach={(node) => {
                    compactInput = node;
                  }}
                />
              </If>
              <If when={input.compact === undefined}>
                <ComposerView
                  messageTarget={() => {
                    const pane = shell();
                    if (!pane?.closePane && !pane?.besideSessionIds?.().length) return null;
                    return isBakaSession() ? tr('Baka') : (handle()?.title() ?? null);
                  }}
                  dropFiles={(drop) => {
                    dropFiles = drop;
                  }}
                  fileDragging={fileDragging}
                  measureComposerCard={measureComposerCard.set}
                  aboveTray={
                    <BakaComposerActions
                      pinnedTemplates={pinnedBakaTemplates}
                      onActivatePinnedTemplate={activatePinnedPrompt}
                      canSendPinnedTemplate={canSendPinnedPrompt}
                      canInsertPinnedTemplate={canInsertPinnedPrompt}
                      pinnedSendBlockMessage={pinnedSendBlockMessage}
                      workerPillsVisible={bakaWorkerPillsVisible}
                      workerPillsDotVisible={bakaWorkerPillsDotVisible}
                      workerPills={bakaWorkerPills}
                      workerPillsScopeKey={() => host.rootId}
                      onOpenWorkerPill={openBakaWorkerPill}
                      choiceStrip={{
                        openChoices: activeBakaOpenChoices,
                        visibility: () =>
                          isBakaSession() ? (handle()?.bakaChoiceVisibility?.() ?? null) : null,
                        lastFocusedKey: () =>
                          isBakaSession() ? (handle()?.lastFocusedBakaChoiceKey?.() ?? null) : null,
                        onJumpChoice: (choice) => {
                          void handle()?.jumpToBakaChoice?.(choice);
                        },
                        onDismissAll: () =>
                          isBakaSession() ? handle()?.dismissAllBakaChoices?.() : undefined,
                      }}
                    />
                  }
                  blocked={reloading}
                  active={() =>
                    !automationsOpen() &&
                    overlay() === null &&
                    !reloading() &&
                    !holdingPrevious() &&
                    (shell()?.visible() ?? false)
                  }
                  session={presentedComposerSession}
                  pending={() =>
                    selected() === null && pendingWorkspace() ? pendingComposer() : null
                  }
                  stopAction={stopAction}
                  needsConnection={noConnections}
                  request={request}
                  shelfStatus={shelfStatus}
                  attach={(node) => {
                    for (const unbind of unbindEditorKeys.splice(0)) unbind();
                    composerEditor.set(node);
                    composerEditorOwner.set(untracked(presentedComposerSession)?.sessionId ?? null);
                    bindKeys(node);
                    cleanup(() => {
                      if (composerEditor() !== node) return;
                      composerEditor.set(null);
                      composerEditorOwner.set(null);
                      for (const unbind of unbindEditorKeys.splice(0)) unbind();
                    });
                  }}
                  commands={composerCommands}
                  role={
                    <If when={selected() === null && pendingWorkspace() !== null}>
                      <RoleSelect
                        workspace={pendingWorkspace}
                        selected={pendingRole}
                        disabled={() => pendingSending() || pendingFileBusy()}
                        select={(role) => {
                          if (pendingSending()) return;
                          const patch: Partial<Omit<PendingDraft, 'revision'>> = {
                            role,
                          };
                          if (role.backendDisplay?.backend) {
                            patch.backend = role.backendDisplay.backend;
                            patch.backendLabel = role.backendDisplay.label;
                            patch.modelChosen = true;
                            patch.rememberedModel = false;
                          }
                          if (!isExternalBackend(patch.backend ?? pendingBackend())) {
                            const clippedAccess = clipAccessByRole(draftAccess(), role);
                            if (clippedAccess !== null && clippedAccess !== draftAccess()) {
                              patch.access = clippedAccess;
                            }
                          }
                          updatePending(patch);
                          if (role.backendDisplay?.backend) void pendingModel.refreshModel();
                        }}
                        clear={() => {
                          if (pendingSending()) return;
                          updatePending({ role: null });
                        }}
                        createFromCurrent={() => {
                          const rolePerm = pendingRole()?.permissions;
                          const currentAccess = isExternalBackend(pendingBackend())
                            ? null
                            : draftAccess();
                          stageRoleNavigation(
                            {
                              kind: 'create',
                              prefill: {
                                backend: pendingBackend(),
                                permissions:
                                  rolePerm && rolePerm !== 'inherit'
                                    ? rolePerm
                                    : currentAccess === 'read_only'
                                      ? 'read_only'
                                      : currentAccess === 'workspace_write'
                                        ? 'workspace_write'
                                        : 'inherit',
                              },
                            },
                            host.rootId,
                          );
                          shell()?.openSettings(undefined, 'roles');
                        }}
                      />
                    </If>
                  }
                  models={
                    <>
                      <If when={selected() === null && pendingWorkspace() !== null}>
                        <ModelSelect
                          owner={pendingModel}
                          instance={pendingModelInstance}
                          current={() =>
                            alive && selected() === null && pendingWorkspace() !== null
                          }
                          toggle={() =>
                            pendingModelInstance.set(
                              pendingModelInstance() === null ? ++overlayInstance : null,
                            )
                          }
                          close={(instance) => {
                            if (pendingModelInstance() !== instance) return false;
                            pendingModelInstance.set(null);
                            return true;
                          }}
                          manage={({ instance }) => {
                            if (pendingModelInstance() !== instance) return;
                            pendingModelInstance.set(null);
                            shell()?.openSettings(undefined, 'connections');
                          }}
                          select={async (_instance, backend, label) => {
                            if (pendingSending()) return;
                            const nextLabel =
                              label ??
                              (sameRoute(pendingBackend(), backend) ? pendingBackendLabel() : null);
                            const pinnedRole = pendingRole()?.backendDisplay?.backend ?? null;
                            const roleDeviated =
                              pinnedRole !== null && !sameBackend(pinnedRole, backend);
                            updatePending({
                              backend,
                              backendLabel: nextLabel,
                              modelChosen: true,
                              rememberedModel: false,
                              ...(roleDeviated ? { role: null } : {}),
                            });
                            rememberModel(backend, nextLabel);
                            await pendingModel.refreshModel();
                          }}
                        />
                      </If>
                      <Each<ConversationHandle>
                        of={handle() ? [handle()!] : []}
                        key={(owner: ConversationHandle) => owner.sessionId}
                      >
                        {(item) => {
                          const owner = item();
                          return (
                            <ModelSelect
                              owner={owner}
                              running={() => owner.run() !== null}
                              instance={() => {
                                const current = overlay();
                                return current?.kind === 'models' &&
                                  current.sessionId === owner.sessionId
                                  ? current.instance
                                  : null;
                              }}
                              current={() => selected() === owner.sessionId && handle() === owner}
                              toggle={toggleModels}
                              close={(instance) => closeModels(owner, instance)}
                              manage={manageModels}
                              select={(instance, backend, label) =>
                                chooseModel(owner, instance, backend, label)
                              }
                            />
                          );
                        }}
                      </Each>
                    </>
                  }
                  chooseWorkspace={inputAction(invokeCommand, {
                    id: 'workspace',
                    sessionId: selected(),
                  })}
                  hideWorkspace={() => sessionWorkspaceUi().hideComposerWorkspace}
                  usageLimits={
                    platform.idiom === 'terminal' ? undefined : (
                      <ComposerUsageLimits
                        backend={() => usageComposer()?.backend() ?? null}
                        model={() => {
                          const details = usageComposer()?.modelDetails();
                          return details?.kind === 'ready' ? details.choice.label : null;
                        }}
                      />
                    )
                  }
                  workspacePicker={
                    platform.idiom === 'terminal' || side ? undefined : (
                      <RecentWorkspaces
                        path={() =>
                          selected() === null
                            ? pendingWorkspaceLabel()
                            : (handle()?.workspace() ?? '')
                        }
                        recent={recentWorkspaces}
                        open={recentOpen}
                        changed={(open) => recentOpen.set(open)}
                        disabled={() =>
                          pendingSending() || pendingFileBusy() || pickingWorkspaceFolder()
                        }
                        choose={(item) => {
                          recentOpen.set(false);
                          void create(
                            { kind: 'directory', path: item.path },
                            selected(),
                            item.path,
                          );
                        }}
                        browse={() => {
                          recentOpen.set(false);
                          invokeOwn('workspace');
                        }}
                      />
                    )
                  }
                  settings={inputAction(invokeCommand, {
                    id: 'settings',
                    sessionId: selected(),
                  })}
                />
              </If>
            </View>
            <If when={input.compact === undefined && automationsOpen()}>
              <Automations
                selected={selected}
                sessionFilter={() => automationsView()?.sessionId ?? null}
                clearSessionFilter={() =>
                  withAutomationsLeave(() => automationsView.set({ sessionId: null }))
                }
                browserHeader={() => browserHeader(selected())}
                titleSlot={() => {
                  const fleet = effectiveFleet();
                  if (
                    !fleet?.openAutomationsOn ||
                    (fleet.roots().length <= 1 && fleet.wslEnvs().length === 0)
                  ) {
                    return undefined;
                  }
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                        minWidth: 0,
                      }}
                    >
                      <Text
                        style={[
                          {
                            color: useResolvedTheme().colors.text,
                            flexShrink: 1,
                            minWidth: 0,
                            fontWeight:
                              platform.idiom === 'terminal'
                                ? FONT_WEIGHTS.medium
                                : FONT_WEIGHTS.semibold,
                          },
                          { numberOfLines: 1, textOverflow: 'ellipsis' },
                        ]}
                      >
                        {tr('Automations')}
                      </Text>
                      <ComputerSwitcher
                        title={tr('Automations')}
                        testID="automations-computer-switcher"
                        roots={() => effectiveFleet()?.roots() ?? []}
                        wslEnvs={() => effectiveFleet()?.wslEnvs() ?? []}
                        activeRootId={() => host.rootId}
                        activatingDistro={() =>
                          effectiveFleet()?.activatingAutomationsWsl?.() ?? null
                        }
                        onSelectRoot={(nextRootId) =>
                          effectiveFleet()?.openAutomationsOn?.(nextRootId, null)
                        }
                        onActivateWsl={(distro) =>
                          effectiveFleet()?.activateWslForAutomations?.(distro)
                        }
                      />
                    </View>
                  );
                }}
                commands={() => invokeOwn('commands')}
                registerLeaveGuard={(guard) => {
                  automationsLeaveGuard = guard;
                }}
                openConversation={(id, homeRoomSessionId) => {
                  const fleet = effectiveFleet();
                  if (homeRoomSessionId && fleet)
                    fleet.openSession(
                      { rootId: host.rootId, sessionId: id, kind: 'agent' },
                      homeRoomSessionId,
                    );
                  else void commitSelectBrowsed(id, selected());
                }}
              />
            </If>

            <Each
              of={overlay() && overlay()!.kind !== 'models' ? [overlay()!] : []}
              key={(value: Overlay) => value.instance}
            >
              {(value) => {
                const current = value();
                const close = inputAction(closeOverlay, current.instance);
                if (current.kind === 'goal')
                  return (
                    <GoalDialog
                      goal={current.goal}
                      objective={current.objective}
                      close={() => closeOverlay(current.instance)}
                    />
                  );
                if (current.kind === 'role')
                  return (
                    <AppliedRoleDialog
                      role={current.role}
                      backend={current.backend}
                      edit={(slug, location) => {
                        const activeWs = browsing
                          .sessions()
                          .find((session) => session.id === current.sessionId)?.workspace;
                        stageRoleNavigation(
                          {
                            kind: 'edit',
                            slug,
                            location: location ?? undefined,
                            workspace: location?.startsWith('project:') ? activeWs : undefined,
                          },
                          host.rootId,
                        );
                        shell()?.openSettings(undefined, 'roles');
                      }}
                      close={() => closeOverlay(current.instance)}
                    />
                  );
                if (current.kind === 'compact')
                  return (
                    <CompactDialog
                      owner={current.owner}
                      prompt={current.prompt}
                      close={() => closeOverlay(current.instance)}
                    />
                  );
                if (current.kind === 'search')
                  return (
                    <RecallSearch
                      fleet={effectiveFleet()}
                      initialQuery={current.initialQuery}
                      origin={current.sessionId}
                      within={current.within}
                      open={(origin, target) =>
                        target.ref.rootId === host.rootId &&
                        target.ref.kind === 'agent' &&
                        (!target.homeRoomSessionId || !effectiveFleet()?.recall)
                          ? openRecalled(current.instance, origin, target)
                          : effectiveFleet()!.recall!.open(
                              target.ref,
                              target.anchor,
                              target.homeRoomSessionId,
                            )
                      }
                      onImport={() => {
                        closeOverlay(current.instance);
                        open({
                          kind: 'settings',
                          sessionId: selected(),
                          page: encodeImportSettingsPage(),
                        });
                      }}
                      close={() => closeOverlay(current.instance)}
                    />
                  );
                if (current.kind === 'sessions')
                  return (
                    <WindowDialog
                      animation="none"
                      onOpenChange={() => closeOverlay(current.instance)}
                      style={{
                        flex: 1,
                        paddingTop: floatingSidebarDialogTop(),
                        backgroundColor: useResolvedTheme().colors.scrim,
                      }}
                    >
                      <View style={{ backgroundColor: useResolvedTheme().colors.background }}>
                        <Header
                          title={current.sessionId === null ? '' : tr('Sessions')}
                          commands={inputAction(invokeCommand, {
                            id: 'commands',
                            sessionId: current.sessionId,
                          })}
                          browser={{
                            ...browserHeader(current.sessionId, true),
                            close: () => closeOverlay(current.instance),
                          }}
                        />
                      </View>
                      <View
                        style={{
                          width: '100%',
                          maxWidth: 640,
                          flex: 1,
                          minHeight: 0,
                          backgroundColor: useResolvedTheme().surfaces.canvas.background,
                        }}
                      >
                        <WorkspaceBrowser
                          {...browserProps}
                          fleet={effectiveFleet()}
                          close={() => closeOverlay(current.instance)}
                        />
                      </View>
                    </WindowDialog>
                  );
                if (current.kind === 'restore_project')
                  return (
                    <ProjectRestoreDialog
                      project={current.project}
                      location={current.location}
                      blocked={() => connectionLost() || recovering()}
                      close={() => closeOverlay(current.instance)}
                      restored={async (project) => {
                        await browsing.refresh();
                        if (alive) expandProjectGroup(project.reference.id);
                      }}
                      onSettled={() => void refreshControls().catch(() => {})}
                    />
                  );
                if (current.kind === 'rename_project')
                  return (
                    <ProjectRenameDialog
                      project={current.project}
                      blocked={() => connectionLost() || recovering()}
                      close={() => closeOverlay(current.instance)}
                      renamed={async () => {
                        await browsing.refresh();
                      }}
                      onSettled={() => void refreshControls().catch(() => {})}
                    />
                  );
                if (current.kind === 'remove_project')
                  return (
                    <ProjectRemoveDialog
                      target={current.target}
                      initialSessions={current.initialSessions}
                      nativeWorkers={nativeWorkers()}
                      blocked={() => connectionLost() || recovering()}
                      archiveSession={async (session) => {
                        await performSessionAction(control, { kind: 'archive', session });
                      }}
                      close={() => closeOverlay(current.instance)}
                      removed={async ({ archivedSessions, archivedProject }) => {
                        const activeId = selected();
                        for (const archivedId of archivedSessions) {
                          if (archivedId === activeId) historyCache.invalidate(archivedId);
                          else evictMountedSession(archivedId);
                        }
                        const owner = handle();
                        if (owner && archivedSessions.includes(owner.sessionId))
                          await owner.refresh();
                        if (alive && (archivedProject || current.target.kind === 'path'))
                          forgetProjectGroup(current.target.key);
                        await browsing.refresh();
                      }}
                      onSettled={() => void refreshControls().catch(() => {})}
                    />
                  );
                if (current.kind === 'workspaces' || current.kind === 'change-workspace')
                  return (
                    <WorkspacePicker
                      purpose={current.kind === 'workspaces' ? current.purpose : undefined}
                      instance={current.instance}
                      current={() =>
                        overlay()?.instance === current.instance && selected() === current.sessionId
                      }
                      close={closeOverlay}
                      create={(workspace, label) => {
                        if (current.kind === 'workspaces' && current.purpose === 'project') {
                          if (workspace.kind === 'directory')
                            void projectRegistration.registerPath(workspace.path);
                          return;
                        }
                        if (current.kind !== 'change-workspace') {
                          if (automationsOpen() && automationsLeaveGuard) {
                            closeOverlay(current.instance);
                            automationsLeaveGuard(() => {
                              closeAutomations();
                              void create(workspace, current.sessionId, label);
                            });
                            return;
                          }
                          closeAutomations();
                          return create(workspace, current.sessionId, label);
                        }
                        if (workspace.kind !== 'directory')
                          throw new Error('Workspace picker must return a directory');
                        return changeSessionWorkspace(current, workspace.path);
                      }}
                    />
                  );
                return (
                  <Palette
                    instance={current.instance}
                    commands={commands({
                      instance: current.instance,
                      sessionId: current.sessionId,
                    })}
                    close={closeOverlay}
                  />
                );
              }}
            </Each>
            {terminalInterrupt && <TerminalInterrupt state={terminalInterrupt} />}
          </View>
        </viewRuntimeContext.Provider>
      );
    },
    enabled(id: string) {
      if (!shell() || reloading()) return false;
      // A side pane holds one open conversation; navigation belongs to the main pane.
      if (side && ['new', 'workspace', 'browse', 'sessions'].includes(id)) return false;
      if (id === 'workspace' || id === 'files') {
        const policy = sessionWorkspaceUi();
        return id === 'workspace' ? policy.allowWorkspaceCommand : policy.allowFilesCommand;
      }
      if (id === 'baka') return true;
      if (id === 'goal') return handle()?.goal.view()?.enabled ?? pendingWorkspace() !== null;
      if (id === 'copy') return !!handle()?.connected();
      if (['compact', 'latest', 'history-focus', 'activity-focus'].includes(id))
        return handle() !== null;
      if (id === 'stop') return !!handle()?.connected() && handle()?.run() != null;
      if (id === 'queue') {
        const owner = handle();
        return (
          !!owner &&
          owner.connected() &&
          owner.editable() &&
          owner.run() !== null &&
          !owner.sendBlock() &&
          hasComposerContent(owner.draft().trim(), owner.attachments.files(), owner.quotes()) &&
          !matchComposerCommand(
            commandCandidates().map((entry) => entry.metadata),
            owner.draft(),
          )
        );
      }
      return true;
    },
    run(id: string, argument?: string) {
      const source = {
        instance: overlay()?.instance ?? null,
        sessionId: selected(),
      };
      switch (id) {
        case 'commands':
          return open({ kind: 'commands', sessionId: selected() });
        case 'browse':
          return open({ kind: 'sessions', sessionId: selected() });
        case 'sessions':
          return commandSessions(source);
        case 'find':
          return commandFind(source);
        case 'new':
          return commandNew(source);
        case 'baka':
          return commandBaka(source);
        case 'workspace':
          return commandWorkspace(source);
        case 'models':
          return commandModels(source);
        case 'settings':
          return commandSettings(source, 'connections');
        case 'memory':
        case 'skills':
        case 'mcp':
        case 'roles':
          return commandSettings(source, id);
        case 'files':
          return commandFiles(source);
        case 'goal':
          return commandGoal(source, argument);
        case 'compact':
          return commandCompact(source, argument);
        case 'copy':
          if (closeCommand(source)) return handle()?.copyReply(argument);
          return false;
        case 'latest':
          return commandLatest({
            ...source,
            turnId: handle()?.activeTurn() ?? null,
          });
        case 'history-focus':
          return commandHistory(source);
        case 'activity-focus':
          return commandActivity({
            ...source,
            turnId: handle()?.activityTurn() ?? null,
          });
        case 'stop':
          return commandStop({
            ...source,
            runId: handle()?.run() ?? null,
          });
        case 'queue':
          return commandQueue(source);
      }
    },
    async prepareReload() {
      if (pendingSending() || pendingCreateUncertain() || pendingHandoff())
        throw new UiError('Finish or recover the pending action before reloading.');
      await pendingIntake();
      await Promise.all([recentWrite, recentModelWrite]);
      const owner = handle();
      if (owner) await owner.captureScrollPosition();
      if (owner && !(await owner.flushDraft()))
        throw new UiError(
          'Draft could not be saved or restored. Its existing contents are preserved.',
        );
      await draftWriteQueue.drainAll(host);
      await whenSessionScrollIdle();
      if (!alive || handle() !== owner) throw new UiError('Conversation navigation was cancelled.');
      return null;
    },
  };
}

function projectComposerCompletion(
  host: Host,
  target: AgentCompletionTarget,
  roomDirectory?: () => ConversationShell['roomDirectory'] | undefined,
  currentBakaSessionId?: () => string | null,
): ComposerCompletionSource {
  const placeholderBakaCandidate = (options: {
    id: string;
    rootId?: string;
    rootName?: string;
    resolveSessionId?: () => Promise<string | null>;
  }): ComposerSessionCandidate =>
    ({
      id: options.id,
      kind: 'agent',
      title: tr('Baka'),
      updatedAt: 0,
      pinned: false,
      activity: 'idle',
      workspace: { path: '' },
      ...(options.rootId ? { rootId: options.rootId } : {}),
      ...(options.rootName ? { rootName: options.rootName } : {}),
      isBaka: true,
      ...(options.resolveSessionId ? { resolveSessionId: options.resolveSessionId } : {}),
    }) as ComposerSessionCandidate;

  return {
    files:
      target.kind === 'draft' && target.workspace === null
        ? null
        : (query, directory) =>
            host.subscribe('agent', 'fileCandidates', {
              target,
              query,
              ...(directory ? { directory } : {}),
            }),
    async sessions(query) {
      const directory = roomDirectory?.();
      const currentRootId = host.rootId || directory?.rootId();
      const allRoots = directory?.roots() ?? [];
      const currentRoot = currentRootId
        ? allRoots.find((root) => root.rootId === currentRootId)
        : undefined;
      const peerRoots = allRoots.filter(
        (root) =>
          root.rootId !== currentRootId && root.connected && root.endpoints.includes('agent'),
      );
      const ownBakaId =
        currentBakaSessionId?.() ??
        (currentRootId ? (directory?.bakaSessionId?.(currentRootId) ?? null) : null);
      const bakaCandidates: ComposerSessionCandidate[] = [];
      const ownComputerLabel = peerRoots.length > 0 ? currentRoot?.name : undefined;
      if (
        (ownBakaId || (currentRootId && directory?.openBaka)) &&
        matchesBakaMentionQuery(query, ownComputerLabel)
      ) {
        bakaCandidates.push(
          placeholderBakaCandidate({
            id: ownBakaId ?? '',
            rootName: ownComputerLabel,
            resolveSessionId:
              ownBakaId || !currentRootId || !directory?.openBaka
                ? undefined
                : () => directory.openBaka!(currentRootId),
          }),
        );
      }
      const peerBakaIds = new Map<string, string>();
      for (const root of peerRoots) {
        const peerBakaId = directory?.bakaSessionId?.(root.rootId) ?? null;
        if (peerBakaId) peerBakaIds.set(root.rootId, peerBakaId);
        if ((peerBakaId || directory?.openBaka) && matchesBakaMentionQuery(query, root.name)) {
          bakaCandidates.push(
            placeholderBakaCandidate({
              id: peerBakaId ?? '',
              rootId: root.rootId,
              rootName: root.name,
              resolveSessionId:
                peerBakaId || !directory?.openBaka
                  ? undefined
                  : () => directory.openBaka!(root.rootId),
            }),
          );
        }
      }
      const [rooms, conversations, ...peerLists] = await Promise.all([
        searchSessions(host, 'room', query),
        searchSessions(host, 'agent', query),
        ...peerRoots.map(async (root) => {
          try {
            const { recent, mounted } = await directory!.mentionWindow(root.rootId);
            return peerSessionMentions(recent, root, query, peerBakaIds.get(root.rootId), mounted);
          } catch (reason) {
            console.warn('Could not list conversation references:', root.rootId, reason);
            return [];
          }
        }),
      ]);
      const filteredLocalConversations = ownBakaId
        ? conversations.filter((session) => session.id !== ownBakaId)
        : conversations;
      return [
        ...bakaCandidates,
        ...rooms,
        ...filteredLocalConversations,
        ...interleavePeerGroups(peerLists, PEER_MENTION_LIMIT),
      ];
    },
    async notes(query) {
      try {
        const result = await host.query('notes', 'search', {
          ...(query.trim() ? { query: query.trim() } : {}),
          limit: 8,
        });
        return result.notes.map((n) => ({ id: n.id, title: n.title, uri: n.uri }));
      } catch {
        return [];
      }
    },
    skills: ({ query, backend }) =>
      host.query('agent', 'skillCandidates', { target, backend, query }),
    async roles(query) {
      const response = await host.query(
        'agent',
        'roles',
        target.kind === 'session'
          ? { sessionId: target.sessionId }
          : target.workspace
            ? { workspace: target.workspace }
            : {},
      );
      const q = query.trim().toLowerCase();
      return response.roles.filter((role) => {
        if (role.overridden || role.availability.kind !== 'available') return false;
        if (!q) return true;
        return (
          role.name.toLowerCase().includes(q) ||
          role.slug.toLowerCase().includes(q) ||
          (role.description ?? '').toLowerCase().includes(q)
        );
      });
    },
    pathLabel: host.pathLabel,
  };
}

function projectComposerSession(
  owner: ConversationHandle,
  host: Host,
  roomDirectory?: () => ConversationShell['roomDirectory'] | undefined,
  currentBakaSessionId?: () => string | null,
): ComposerSession<JSX.Element> {
  return {
    sessionId: owner.sessionId,
    prediction: owner.prediction,
    sends: owner.sends,
    retrySend: owner.retrySend,
    editSend: owner.editSend,
    checkSend: owner.checkSend,
    dismissSend: owner.dismissSend,
    completion: projectComposerCompletion(
      host,
      { kind: 'session', sessionId: owner.sessionId },
      roomDirectory,
      currentBakaSessionId,
    ),
    checklist: {
      read: (offset, limit) =>
        host.query('agent', 'checklist', {
          sessionId: owner.sessionId,
          offset,
          ...(limit === undefined ? {} : { limit }),
        }),
      watch: (offset) =>
        host.subscribe('agent', 'watchChecklist', {
          sessionId: owner.sessionId,
          offset,
        }),
    },
    queue: {
      sessionId: owner.queue.sessionId,
      snapshot: owner.queue.snapshot,
      running: owner.queue.running,
      read: owner.queue.read,
      change: owner.queue.change,
    },
    attachments: projectComposerAttachments(owner.attachments, host),
    permissions: {
      sessionId: owner.permissions.sessionId,
      snapshot: owner.permissions.snapshot,
      pending: owner.permissions.pending,
      error: owner.permissions.error,
      select: owner.permissions.select,
    },
    goal: owner.goal,
    projectMcp: {
      proposal: owner.projectMcp.proposal,
      pending: owner.projectMcp.pending,
      pendingAction: owner.projectMcp.pendingAction,
      resuming: owner.projectMcp.resuming,
      error: owner.projectMcp.error,
      notice: owner.projectMcp.notice,
      trust: owner.projectMcp.trust,
      decline: owner.projectMcp.decline,
      dismiss: owner.projectMcp.dismiss,
    },
    draft: owner.draft,
    quotes: owner.quotes,
    removeQuote: owner.removeQuote,
    setQuoteNote: owner.setQuoteNote,
    focusedQuote: owner.focusedQuote,
    focusQuote: owner.focusQuote,
    previewImage: owner.previewImage,
    openAttachment: owner.openAttachment,
    editable: owner.editable,
    loading: owner.loading,
    sendBlock: owner.sendBlock,
    backend: owner.backend,
    modelDetails: owner.modelDetails,
    refreshModel: owner.refreshModel,
    workspace: owner.workspace,
    empty: owner.empty,
    error: owner.error,
    dismissError: owner.dismissError,
    notice: owner.notice,
    recovering: owner.recovering,
    connected: owner.connected,
    run: owner.run,
    execution: owner.execution,
    stopping: owner.stopping,
    continuation: owner.continuation,
    continuing: owner.continuing,
    continueRun: owner.continueRun,
    metrics: owner.metrics,
    contextUsage: owner.contextUsage,
    promptHistory: owner.promptHistory,
    changeDraft: owner.changeDraft,
    submit: owner.submit,
    sendRendered: owner.sendRendered,
    stop: owner.stop,
  };
}

export function SessionSurface(props: {
  input: FloatingSessionInput;
  host: Host;
  workspace: ConversationWindow['workspace'];
}) {
  const { host, input, workspace } = props;
  const { target, editNote } = input;
  const { sessionId } = target;
  const actions = createBakaChoiceDispatcher((method, payload) => host.control(method, payload));
  type FloatingViewerEntry = {
    readonly id: number;
    readonly image: GalleryImage;
    readonly restoreFocus?: () => boolean;
    dismissed: boolean;
    dismiss(): void;
    close(): void;
  };
  const floatingViewer = signal<FloatingViewerEntry | null>(null);
  let floatingAlive = true;
  let floatingViewerGen = 0;
  let nextFloatingViewerId = 0;
  effect(() => {
    input.onViewerOpenChange?.(floatingViewer() !== null);
  });
  cleanup(() => {
    floatingAlive = false;
    floatingViewerGen++;
    untracked(floatingViewer)?.dismiss();
    input.onViewerOpenChange?.(false);
  });
  const openFloatingViewer = (
    image: GalleryImage,
    restoreFocus?: () => boolean,
    viewerOptions?: { onDismiss?: () => void },
  ): FloatingViewerEntry => {
    floatingViewerGen++;
    untracked(floatingViewer)?.dismiss();
    const id = ++nextFloatingViewerId;
    const entry: FloatingViewerEntry = {
      id,
      image,
      restoreFocus,
      dismissed: false,
      dismiss() {
        if (entry.dismissed) return;
        entry.dismissed = true;
        viewerOptions?.onDismiss?.();
      },
      close() {
        if (!floatingAlive || floatingViewer() !== entry) return;
        entry.dismiss();
        floatingViewer.set(null);
        entry.restoreFocus?.();
      },
    };
    floatingViewer.set(entry);
    return entry;
  };
  const renderFloatingViewer = () => (
    <Each of={floatingViewer() ? [floatingViewer()!] : []} key={(entry) => entry.id}>
      {(current) => {
        const entry = current();
        return <ImageViewer images={[entry.image]} onDismiss={entry.dismiss} close={entry.close} />;
      }}
    </Each>
  );
  const sharedActions = {
    editNote,
    onSubmitChoice: actions.submit,
    onDismissChoice: actions.dismiss,
    previewImage: (image: ImagePreview) => {
      openFloatingViewer(
        {
          uri: image.uri,
          width: image.width,
          height: image.height,
          title: image.title?.trim() || tr('Original image'),
        },
        image.restoreFocus,
      );
    },
    openAttachment: (attachment: AttachmentFilePreview) =>
      workspace()?.openAttachment?.(attachment, false),
  };
  if (target.kind !== 'session')
    return (
      <View>
        <FloatingOutbox target={target} engage={input.engage} {...sharedActions} />
        {renderFloatingViewer()}
      </View>
    );
  type Page = Extract<Output<'agent', 'history'>, { kind: 'ready' }>;
  const page = signal<Page | null | undefined>(undefined);
  const transcript = createBakaTranscript(host, sessionId);
  let generation = 0;
  cleanup(() => {
    generation++;
    transcript.close();
  });
  const load = async () => {
    const current = ++generation;
    const next = await host.query('agent', 'history', {
      sessionId,
      position: { kind: 'tail' },
      view: 'chat',
    });
    if (current === generation) page.set(next.kind === 'ready' ? next : null);
    return next;
  };
  watchFloating(
    load().then((initial) =>
      host.subscribe('agent', 'watch', {
        sessionId,
        after: initial.kind === 'ready' ? (initial.through ?? 0) : 0,
      }),
    ),
    async (delta) => {
      if (
        delta.kind === 'events' &&
        delta.events.some(
          ({ fact }) =>
            fact.kind === 'opened' ||
            fact.kind === 'ended' ||
            fact.kind === 'part_committed' ||
            fact.kind === 'transcript_changed',
        )
      )
        await load();
    },
    () => {
      generation++;
      page.set(null);
    },
  );
  const projection = computed(() => {
    const current = page();
    if (!current) return null;
    const history = new HistoryRows();
    history.put(
      mergeHistoryPage(current.chunks, (key) => history.byKey.get(key), false, current.through),
    );
    return {
      history,
      section: projectProcessGroups({
        rows: orderProcessRows(history.ordered),
        toolActivity: [],
        activeTurnId: null,
      }),
    };
  });
  type Entry = { key: string; row: Row } | { key: string; turnId: string };
  const messages = (turn: string) =>
    transcript.forTurn(turn).filter((message) => isVisibleBakaMessage(message, sessionId));
  const entries = computed(() => {
    const projected = projection();
    const identity = transcript.identity();
    const result: Entry[] = [];
    if (!projected || identity === 'unknown') return result;
    const { history, section } = projected;
    const rooms = roomOnlyTurns(history.ordered);
    const baka = identity === 'baka';
    let turn: string | undefined;
    const publish = () => {
      if (baka && turn && messages(turn).length) result.push({ key: 'baka/' + turn, turnId: turn });
    };
    for (const entry of section.entries) {
      const row = entry.kind === 'message' ? history.byId.get(entry.rowId) : undefined;
      const next = entry.kind === 'process' ? entry.turnKey : historyTurnKey(row);
      if (next !== turn) {
        publish();
        turn = next;
      }
      if (!row || entry.kind !== 'message' || row.sourceCitation || (turn && rooms.has(turn)))
        continue;
      if (baka && bakaChatHidesRow(row)) continue;
      if (
        entry.processTurnKey &&
        !section.turns.get(entry.processTurnKey)?.answerOutputIds.includes(entry.rowId)
      )
        continue;
      if (row.role === 'user' || row.role === 'assistant' || row.role === 'failure')
        result.push({ key: entry.key, row });
    }
    publish();
    return result;
  });
  const scrollTick = signal(0);
  const shared = {
    sessionId,
    scrollTick,
    userScroll: () => scrollTick.update((n) => n + 1),
    ...sharedActions,
    openLink: async (target: string, restore: () => boolean) => {
      const gen = ++floatingViewerGen;
      try {
        const link = await host.openLink(target, sessionId);
        if (!floatingAlive || gen !== floatingViewerGen) return;
        if (!link) return;
        if (link.kind === 'remote-image') {
          openFloatingViewer(
            {
              uri: link.uri,
              title: link.title || tr('Original image'),
              externalUrl: link.externalUrl,
              hostname: link.hostname,
            },
            restore,
          );
          return;
        }
        if (link.kind === 'image') {
          openFloatingViewer(
            {
              uri: link.uri,
              title: tr('Original image'),
            },
            restore,
          );
          return;
        }
        const title = isWorkspacePath(link.path)
          ? host.pathLabel(link.path)
          : isExternalFilePath(link.path)
            ? externalBasename(link.path.absolute)
            : link.title || tr('Attachment');
        const delegateResolvedFile = () => {
          const ws = workspace();
          if (ws?.openResolvedFile) {
            ws.openResolvedFile(
              {
                sessionId,
                path: link.path,
                title,
                ...(typeof link.line === 'number' ? { line: link.line } : {}),
                ...(typeof link.endLine === 'number' ? { endLine: link.endLine } : {}),
                ...(typeof link.column === 'number' ? { column: link.column } : {}),
              },
              restore,
            );
            return;
          }
          void ws?.openLink(sessionId, target, restore);
        };
        const isKnownDirectory = isExternalFilePath(link.path) && /[\\/]$/.test(link.path.absolute);
        if (typeof link.line !== 'number' && !isKnownDirectory && isRasterImagePath(title)) {
          const fileActions = diskFileActions(host, platform.idiom, sessionId, link.path);
          const hasActions = Object.keys(fileActions).length > 0;
          let entry: FloatingViewerEntry | null = null;
          let activeCancel: (() => void) | null = null;
          const cancelInFlight = () => {
            const cancel = activeCancel;
            activeCancel = null;
            cancel?.();
          };
          entry = openFloatingViewer(
            {
              id: `floating-local-image:${sessionId}:${filePathKey(link.path)}`,
              title,
              ...(hasActions ? { actions: fileActions } : {}),
              async resolve(signal) {
                cancelInFlight();
                let cancelled = Boolean(signal?.cancelled || entry?.dismissed);
                let activeStream: Awaited<ReturnType<Host['readFile']>> | null = null;
                const cancelRead = () => {
                  if (cancelled) return;
                  cancelled = true;
                  const stream = activeStream;
                  activeStream = null;
                  if (stream) void stream.close().catch(() => {});
                };
                activeCancel = cancelRead;
                signal?.onCancel(cancelRead);
                if (cancelled) return new Promise<ResolvedGalleryImage>(() => {});
                const stream = await host.readFile({
                  sessionId,
                  path: link.path,
                  imageOnly: true,
                });
                if (
                  cancelled ||
                  !floatingAlive ||
                  !entry ||
                  entry.dismissed ||
                  floatingViewer() !== entry
                ) {
                  await stream.close().catch(() => {});
                  return new Promise<ResolvedGalleryImage>(() => {});
                }
                activeStream = stream;
                let keepOpen = false;
                try {
                  const captured = await stream.readFile();
                  if (
                    cancelled ||
                    !floatingAlive ||
                    !entry ||
                    entry.dismissed ||
                    floatingViewer() !== entry
                  ) {
                    return new Promise<ResolvedGalleryImage>(() => {});
                  }
                  if (captured.kind === 'image') {
                    keepOpen = true;
                    activeStream = null;
                    return {
                      uri: captured.uri,
                      ...(hasActions ? { actions: fileActions } : {}),
                      dispose: () => {
                        void stream.close().catch(() => {});
                      },
                    };
                  }
                  if (
                    captured.kind === 'binary' ||
                    captured.kind === 'text' ||
                    (captured.kind === 'unsupported' && captured.fileKind === 'directory')
                  ) {
                    if (floatingAlive && entry && !entry.dismissed && floatingViewer() === entry) {
                      entry.dismiss();
                      floatingViewer.set(null);
                      delegateResolvedFile();
                    }
                    return new Promise<ResolvedGalleryImage>(() => {});
                  }
                  if (captured.kind === 'absent') throw new UiError('This file no longer exists.');
                  if (captured.kind === 'changed')
                    throw new UiError(
                      'This file changed while it was being read. Refresh to capture it again.',
                    );
                  throw new UiError('This file is not a supported image.');
                } finally {
                  if (activeCancel === cancelRead) activeCancel = null;
                  if (activeStream === stream) activeStream = null;
                  if (!keepOpen) await stream.close().catch(() => {});
                }
              },
            },
            restore,
            { onDismiss: cancelInFlight },
          );
          return;
        }
        if (isKnownDirectory && isRasterImagePath(title)) {
          delegateResolvedFile();
          return;
        }
      } catch {
        if (!floatingAlive || gen !== floatingViewerGen) return;
      }
      if (!floatingAlive || gen !== floatingViewerGen) return;
      await workspace()?.openLink(sessionId, target, restore);
    },
  };
  return (
    <View style={{ gap: 10 }}>
      <If when={!entries().length}>
        <Text style={{ color: useResolvedTheme().colors.text }}>
          {page() === null
            ? tr('Unavailable')
            : page() === undefined || transcript.identity() === 'unknown'
              ? tr('Loading…')
              : tr('Nothing here yet')}
        </Text>
      </If>
      <Each of={entries()} key={(item) => item.key}>
        {(item) => {
          const entry = item();
          if ('turnId' in entry)
            return <BakaReply floating {...shared} messages={() => messages(entry.turnId)} />;
          return (
            <MessageRow
              {...shared}
              compactChat
              item={() => (item() as { row: Row }).row}
              through={() => page()?.through ?? 0}
              toolMaxHeight={() => windowSize().height}
            />
          );
        }}
      </Each>
      {renderFloatingViewer()}
    </View>
  );
}
