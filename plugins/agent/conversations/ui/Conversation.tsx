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

import { AnswerSourceList } from '../../../../products/maka/workbench/app/AnswerSources';
import {
  answerSource,
  type AnswerSource,
  type InlineCitation,
} from '../../../../products/maka/workbench/app/answerCitations';
import { createTrajectoryRequests } from './trajectoryRequests';
import {
  decideDraftReload,
  flushQueuedDraft,
  handoffFrozenSendToComposer,
  needsConversationLeaveFlush,
  resolveMountedDraftLoad,
} from './draftReload';
import { ConversationSelectionBar } from './ForwardMessagesDialog';
import type { ForwardDestinations, ForwardTarget } from './forwardMessages';
import {
  draftQuoteLimit,
  appendDistinctDraftQuotes,
  setDraftReplyQuote,
  updateDraftQuoteNote,
  upsertDraftQuote,
  confirmAfterProjectMcp,
  mergeRestoredIntoHeldDraft,
  sendRequiresProjectMcpCheck,
  shouldProbeProjectMcpOnAuthorityWait,
  reloadedDraftQuotes,
  restoredDraftQuotes,
  sendReceiptFailure,
  shouldHideAcceptedQueuedStatus,
  shouldProjectPendingSend,
  unsettledSends,
  workingRowActive,
} from './sendReceipt';
import { resolveConversationHeaderWorkspace } from './bakaWorkspaceUi';
import {
  createHistoryEnd,
  createHistoryPagingJump,
  historyEndTolerance,
  historyScrollMovement,
} from './historyEnd';
import { createHistoryPrefetch, HISTORY_LOOKAHEAD_VIEWPORTS } from './historyPrefetch';
import { quietWaits, retrying, waitActivity } from './runWaits';
import { ConversationSkeleton } from '../../../../products/maka/workbench/app/Loading';
import type { RecallAnchor } from '../../../../products/maka/workbench/app/RecallSearch';
import {
  SessionInspector,
  type InspectorTab,
} from '../../../../products/maka/workbench/app/SessionInspector';
import { sidebarPreferences } from '../../../../products/maka/workbench/app/sidebarPreferences';
import {
  clampDockedWidth,
  computeInspectorContainerLayout,
  createAutoSidebarController,
  DOCKED_DEFAULT_WIDTH,
  type RequestContextLocator,
  type RequestContextSurfaceMode,
  type RequestContextTab,
} from '../../../../products/maka/workbench/app/trajectory/requestContextCore';
import { createRequestContextStore } from '../../../../products/maka/workbench/app/trajectory/requestContextStore';
import {
  SessionFamilyBreadcrumb,
  SessionFamilyTrigger,
  type FamilyParent,
} from '../../../../products/maka/workbench/app/SessionFamily';
import { siblingTarget } from '../../../../products/maka/workbench/app/sessionFamilyState';
import type {
  SelectionAskMode,
  WorkspacePullRequestTarget,
  WorkspaceSourceItem,
} from '../../../../packages/plugin-sdk/src/workspace-view.js';
import { delayed } from '../../../../products/maka/workbench/app/delayed';
import { createPendingRecovery } from '../../../../products/maka/workbench/app/pendingRecovery';
import {
  createText,
  createTransientText,
  UiError,
  errorMessage,
  errorText,
  isObservationCancelled,
  renderText,
  type UiText,
  message as uiMessage,
} from '../../../../products/maka/workbench/app/text';
import { tr, type MessageKey } from '../../../../products/maka/workbench/app/locale';
import {
  formatCompactCount,
  formatDecimal,
} from '../../../../products/maka/workbench/app/numberFormat';
import type { StagedFile } from 'maka/host';
import type {
  AgentContinuationRejection,
  AgentContinuationResult,
  AgentExecution,
  RunId,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import {
  batch,
  Canvas,
  cleanup,
  computed,
  createAnimatedValue,
  effect,
  inputAction,
  lifecycle,
  List,
  PanResponder,
  signal,
  Text,
  untracked,
  View,
} from 'nsh';
import type { Bounds, JSX, ListRef, Point, ReadonlyListSource, Signal, ViewRef } from 'nsh';
import { Presence, TextView } from 'nsh/base';
import { immutableAsset } from '../../../../products/maka/workbench/app/immutableAsset';
import {
  buildTurnWindowBounds,
  createDocumentTargetsCache,
  createScanPublishScheduler,
  extractArtifactAttachmentMentions,
  extractDocumentAssetMentions,
  extractFoldedWorkerReportSummaries,
  extractHistoryAttachmentMentions,
  extractWorkerReportSummary,
  isActiveStreamingRow,
  isBakaTurnReportsReady,
  isMoreCompleteCoverage,
  isPreviewableHistoryImageMime,
  isScanEligibleHistoryRow,
  preferBakaTurnFallback,
  preferMoreCompleteRow,
  preferNewerStreamingRow,
  reportedImageSessionFromSummaries,
  resolveBakaTurnJumpTarget,
  rowTextCoverage,
  SessionAssetIndex,
  toRowCoverageSummary,
  type BakaTurnFallbackPosition,
  type DocumentTarget,
  type RowCoverageSummary,
  type RowTextCoverage,
  type SessionAssetAnchor,
  type SessionLink,
  type TurnWindowBounds,
  type WorkerReportSummary,
} from '../../../../products/maka/workbench/app/sessionLinks';
import { keymap, platform, reduceMotion, Storage } from 'nsh';
import { AnimatedValue } from 'nsh';
import { draftWriteQueue } from '../../../../products/maka/workbench/app/draftWriteQueue';
import {
  useHost,
  loadDraft,
  saveDraft,
  reserveSend,
  confirmSend,
  pendingSends,
  recoverSend,
  sendDelivery,
  type SendDelivery,
  retrySend,
  restoreSend,
  dismissSend,
  abandonSend,
  type SendOperation,
  type ScopedHost,
} from '../../../../products/maka/workbench/app/host';
import {
  Button,
  FONT_WEIGHTS,
  IconButton,
  MenuItem,
  animateDisclosure,
  resolveInspectorLayoutTransition,
  resolveInspectorPanelMotion,
  resolveInteractiveSurfaceTextColors,
  resolveReadingMotion,
  resolveSecondaryTextStyle,
  resolveToolbarControlStyle,
  useResolvedTheme,
} from '@maka-agent/ui';
import { Disclosure } from '../../../../products/maka/workbench/app/Disclosure';
import { ViewSegment, ViewSegmentGroup } from '../../../../products/maka/workbench/app/ViewSegment';
import {
  Header,
  type BrowserHeader,
} from '../../../../products/maka/workbench/app/WorkbenchHeader';
import {
  acceptedSend,
  activityMessage,
  advanceWorkMetadataThrough,
  applyWorkTailThought,
  hasTextPrefix,
  hasCompleteBody,
  sameHistoryRow,
  compareHistoryOrder,
  historyTurnKey,
  historyChunkKey,
  historyRowKey,
  historyRowThrough,
  rootEventSequence,
  historyFollowPosition,
  historyFollowTail,
  roomOnlyTurns,
  roomTurnNeedsBackfill,
  chatTurnVisibility,
  compareRows,
  HistoryRows,
  PendingToolSettlements,
  mergeHistoryPage,
  type ConversationHistoryPage,
  openingUserMessage,
  replayStartCursor,
  groupStepsFollowCursor,
  senderSession,
  isReplyWithActions,
  recentReplyTarget,
  stableRowId,
  collectHydratedRowTailPages,
  replaceHistoryMetadata,
  pruneConversationWindowStates,
} from '../../../../products/maka/workbench/app/history';
import type { Row, Subscription } from '../../../../products/maka/workbench/app/history';
import { useImportantReplies } from '../../../../products/maka/workbench/app/importantReplies';
import {
  sessionIdFromLink,
  skillTokenVisibleText,
} from '../../../../products/maka/workbench/app/skillTokenText';
import {
  specReplyExcerpt,
  type SpecRetryControl,
} from '../../../../products/maka/workbench/app/spec/session';
import { dedupePromptHistory } from '../../../../products/maka/workbench/app/promptHistory';
import {
  TranscriptOverlay,
  type LivePart,
} from '../../../../products/maka/workbench/app/transcriptOverlay';
import {
  TrajectoryInspector,
  TrajectoryOverview,
  TrajectoryRecord,
  TrajectoryRequest,
  TrajectoryRequestInspector,
  TrajectoryToolbar,
  TrajectoryTurn,
  trajectoryLabel,
} from '../../../../products/maka/workbench/app/TrajectoryLedger';
import { viewRuntimeContext } from '../../../../products/maka/workbench/app/plugins/viewContext';
import {
  projectTrajectory,
  trajectoryRecordMatches,
  trajectoryRecordKey,
  trajectoryTurnKey,
  trajectorySelectionRange,
  trajectoryTimeline,
  trajectoryTimelineKeysInRange,
  trajectoryTimelineTurnsInRange,
  visibleTrajectory,
  type TrajectoryEntry,
  type TrajectorySelection,
} from '../../../../products/maka/workbench/app/trajectory';
import { thinkingSummary } from '../../../../products/maka/workbench/app/thinkingSummary';
import type {
  ComposerSession,
  ComposerContinuation,
  ComposerPrediction,
  ComposerQueue,
  ComposerSendAction as SendAction,
  ComposerSendBlock,
  ComposerSendStatus,
} from '../../../../packages/plugin-sdk/src/composer-view.js';
import { hasComposerContent } from '../../../../packages/plugin-sdk/src/composer-view.js';
import type { AttachmentDraft } from '../../../../products/maka/workbench/app/attachmentDraft';
import {
  selectionForChoice,
  sameBackend,
  routeKey,
  nativeModelSelection,
  backendName,
} from '../../../../products/maka/workbench/app/modelSelection';
import type {
  BackendIdentity,
  ModelDetails,
} from '../../../../products/maka/workbench/app/modelSelection';
import {
  CompactionDivider,
  NoteDivider,
} from '../../../../products/maka/workbench/app/CompactionDivider';
import {
  currentTimeZone,
  useLocalDayClock,
} from '../../../../products/maka/workbench/app/localDayClock';
import {
  DayDivider,
  dayLabel,
  NewDivider,
} from '../../../../products/maka/workbench/app/TimelineDividers';
import type { OptimisticMarkRead } from '../../../../products/maka/workbench/app/catalogStatus';
import {
  INITIAL_UNREAD_PLACING,
  cancelPlacingVisit,
  clearReadVisitState,
  compactScrollEndState,
  compactScrollIntentCancelsPlacing,
  createRowHeightTracker,
  dayKey,
  dayMarks,
  endReadVisitState,
  isKnownSessionNewerRead,
  planReadVisitCapture,
  stepUnreadPlacing,
  stopPlacingVisit,
  turnHeads,
  unreadAfter,
  unreadReplyTurn,
  type PlacingControl,
  type ReadBoundary,
  type TurnHead,
  type UnreadVisitPhase,
} from '../../../../products/maka/workbench/app/timelineMarksCore';
import {
  bakaTurnActivity,
  bakaTurnEnding,
  bakaTurnStartTimestamps,
  rowStartTimestamp,
  bakaChatHidesRow,
  resolveBakaHiddenTailAnchorKey,
  createBakaTranscript,
} from '../../../../products/maka/workbench/app/bakaTranscript';
import {
  createScopedCatalog,
  loadScopedCatalog,
} from '../../../../products/maka/workbench/app/scopedCatalog';
import {
  bakaChoiceEntryKey,
  bakaChoiceItemKey,
  classifyChoiceCardViewportPlacement,
  computeChoiceScrollOffset,
  createBakaChoiceDispatcher,
  dismissAllBakaChoices as dismissAllBakaChoicesCore,
  isChoiceCardRectVisible,
  type BakaChoiceDismissAllResult,
  type BakaChoiceDispatcher,
  type BakaChoiceDismissInput,
  type BakaChoiceDismissResultLike,
  type BakaChoiceResolutionLike,
  type BakaChoiceRespondInput,
  type BakaChoiceRespondResultLike,
  type BakaChoiceViewportPlacement,
  type BakaChoiceVisibilitySnapshot,
  type BakaOpenChoiceLike,
} from '../../../../products/maka/workbench/app/bakaChoicesCore';
import {
  BakaNote,
  BakaReply,
  BakaWorking,
  createMergedBakaHeaderProps,
} from '../../../../products/maka/workbench/app/BakaReply';
import { VoiceCallCard } from '../../../../products/maka/workbench/app/VoiceCallCard';
import type { VoiceCall } from '../../../../products/maka/workbench/app/bakaTranscriptCore';
import {
  firstVisibleBakaGroupHeader,
  isTurnSummaryMergeable,
  resolveMergedScrollTargetKey,
  resolveMergedSummaryHeaders,
} from '../../../../products/maka/workbench/app/compactTurnHeaderCore';
import { replyMetrics } from '../../../../products/maka/workbench/app/replyDetails';
import { BakaRestart } from '../../../../products/maka/workbench/app/BakaRestart';
import { sameValue } from '../../../shared/value';
import { SessionAutomationsBadge } from '../../../../products/maka/workbench/app/Automations';
import type { BakaChatActions } from '../../../../products/maka/workbench/app/BakaCapsule';
import { DiscoveryPanel } from '../../../../products/maka/workbench/app/DiscoveryPanel';
import { pickFallbackNativeModel } from '../../../../products/maka/workbench/app/discoveryCore';
import { readSettingsModels } from '../../../../products/maka/workbench/app/settingsModels';
import {
  bakaPartPrefix,
  bakaRowOutputSources,
  isVisibleBakaMessage,
  bakaTurnRowKey,
  parseBakaMessageSequence,
  quoteBakaMessage,
  replyToBakaMessage,
  reportedImageSession,
  nextBakaReadTarget,
  nextWorkerReply,
  shouldAcknowledgeBakaReply,
  summarizeTextExcerpt,
} from '../../../../products/maka/workbench/app/bakaTranscriptCore';
import { ConversationFindBar } from '../../../../products/maka/workbench/app/ConversationFindBar';
import { createConversationFindController } from '../../../../products/maka/workbench/app/conversationFindController';
import {
  findQueryRanges,
  RowFindSegmentCache,
  BoundedPlainTextCache,
  type FindMatchMode,
  type RemoteFindMatch,
  type SearchableSegment,
} from '../../../../products/maka/workbench/app/conversationFindCore';
import { withRoomInvitations } from '../../../../products/maka/workbench/app/RoomInviteCard';
import { markdownExtensions } from '../../../../products/maka/workbench/app/SpecView';
import { splitSpecMarkdown } from '../../../../products/maka/workbench/app/spec/session.ts';
import type {
  HistoryQuote,
  QuoteRef,
  StageActiveContext,
} from '../../../../packages/plugin-sdk/src/index.js';
import { buildStageContextPayload } from '../../../../products/maka/workbench/app/stage/resources';
import type { SideQuestionRequest } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import {
  hasSettledSideAnswer,
  sideAnchor,
  sideQuestionsAt,
  sideTitle,
} from '../../../../products/maka/workbench/app/sideQuestions';
import {
  isRunningQuote as isRunningQuoteAt,
  mergeLoadedSideQuotes,
  pendingSideQuotesForBakaMessage,
  pendingSideQuotesForRow,
  positionOfQuote as positionOfQuoteAt,
  positionOfTurn as positionOfTurnAt,
  quoteFromSession,
  sideQuotesForRow,
  sideQuotesFromHistory,
  sideQuotesNeedAnchoredTurn,
  type SideQuote,
  turnHasPosition as turnHasPositionAt,
  visibleSideNotes,
} from '../../../../products/maka/workbench/app/sideQuestionAnchors';
import {
  isStandardBodyUserRow,
  MessageRow,
  originLabel,
  type MessageViewState,
} from '../../../../products/maka/workbench/app/MessageRow';
import { createLiveRowTracker } from '../../../../products/maka/workbench/app/liveMessageMotion';
import {
  isMessageExportSupported,
  resolveHistoryRowExportMessage,
} from '../../../../products/maka/workbench/app/MessageExportMenu';
import {
  exportMessageFromBakaMessage,
  type ExportMessage,
} from '../../../../products/maka/workbench/app/messageExport';
import {
  bakaSelectionId,
  historySelectionId,
  isBakaMessageExportable,
  recentBakaReply,
  isHistoryRowExportable,
  parseBakaSelectionId,
  parseHistorySelectionId,
} from '../../../../products/maka/workbench/app/messageExportSelectionCore';
import {
  createMessageBatchExportController,
  MessageSelectionBar,
} from '../../../../products/maka/workbench/app/MessageSelectionBar';
import { formatBakaMessagePlainText } from '../../../../products/maka/workbench/app/bakaChoicesCore';
import type { BakaTranscriptMessage } from '../../../../products/maka/workbench/app/bakaTranscript';
import { InlineSections, MarkdownToc } from '../../../../products/maka/workbench/app/MarkdownToc';
import { hasOpenModalSurface } from '../../../../products/maka/workbench/app/ModalDialog';
import { createTurnToc } from '../../../../products/maka/workbench/app/turnToc';
import { compactTranscriptSize } from '../../../../products/maka/workbench/app/QuickBar';
import { FinalActions } from '../../../../products/maka/workbench/app/FinalActions';
import { SideNotes } from '../../../../products/maka/workbench/app/SideQuestionCard';
import {
  readOriginal,
  reportClipboardError,
  writeClipboardText,
} from '../../../../products/maka/workbench/app/MessageCopy';
import {
  MessageEdit,
  MessageEditor,
  RegenerateInFork,
  TurnRetry,
  type InlineEdit,
} from '../../../../products/maka/workbench/app/MessageEdit';
import { createMessageSenders } from '../../../../products/maka/workbench/app/messageSenders';
import { SessionActions } from '../../../../products/maka/workbench/app/SessionActions';
import { Icon } from '../../../../products/maka/workbench/app/Icon';
import {
  isDirectSessionAction,
  type SessionMenuAction,
} from '../../../../products/maka/workbench/app/SessionMenu';
import {
  forkRejectionError,
  sessionActionTarget,
  type SessionAction,
  type SessionActionTarget,
} from '../../../../products/maka/workbench/app/sessionLifecycle';
import { toast } from '../../../../products/maka/workbench/app/toastStore';
import { createProjectMcp } from '../../../../products/maka/workbench/app/projectMcp';
import { createSessionPermissions } from '../../../../products/maka/workbench/app/sessionPermissions';
import { createSessionGoal } from '../../../../products/maka/workbench/app/sessionGoal';
import {
  capabilityHintsAllowed,
  isCapabilityHintSource,
  sharedCapabilityHintStore,
  type ComposerHintContext,
} from '../../../../products/maka/workbench/app/composerCapabilityHints';
import {
  createMessagePrediction,
  ensurePredictionPreferences,
  predictionPreferences,
  predictionTrigger,
  subscribePredictionPreferences,
} from '../../../../products/maka/workbench/app/messagePrediction';
import { ImageViewer } from '../../../../products/maka/workbench/app/ImageViewer';
import { userMessagePresentation } from '../../../../products/maka/workbench/app/SkillMessage';
import {
  BodyImageGalleryProvider,
  createActiveSegmentMemo,
  createBodyImageGallery,
} from '../../../../products/maka/workbench/app/bodyImageGallery';
import {
  buildBodyImageDescriptors,
  type BodyImageMessageInput,
} from '../../../../products/maka/workbench/app/bodyImageGalleryCore';
import {
  groupWork,
  QuietRunSummary,
  QuietTurnRow,
  TurnPanel,
  canonicalCallForTool,
  liveActivityTitle,
  TurnSummary,
} from '../../../../products/maka/workbench/app/TurnPanel';
import {
  groupBakaChatTurns,
  quietGroupKey,
  type BakaQuietTurnSlice,
  type BakaTurnBodyItem,
} from '../../../../products/maka/workbench/app/bakaQuietRuns';
import { turnImages } from '../../../../products/maka/workbench/app/ToolImage';
import type {
  ActivityPage,
  GroupViewState,
  LiveActivity,
  TurnViewState,
} from '../../../../products/maka/workbench/app/TurnPanel';
import {
  activeGroupToolActivity,
  groupLatestIsThought,
  projectProcessGroups,
  sameProcessActivity,
  sameProcessRows,
  orderProcessRows,
  turnOutcome,
  turnWorkFold,
  showTurnSummary,
} from '../../../../products/maka/workbench/app/processGroups';
import type {
  ProcessActivity,
  ProcessEntry,
  ProcessProjection,
  ProcessGroup,
  ProcessRow,
  ToolRowTiming,
  TurnPresentation,
} from '../../../../products/maka/workbench/app/processGroups';
import {
  leftTurnRail,
  railWidth,
  ReturnToLatest,
  TurnNavigation,
} from '../../../../products/maka/workbench/app/TurnNavigation';
import {
  applyLandmarkResponse,
  beginLandmarkRequest,
  bakaNavigationCardReply,
  buildTurnNavigationItems,
  createLandmarkRefreshState,
  failLandmarkRequest,
  historyFollowThreshold,
  navigationHistoryPosition,
  resolveLoadedNavigationAnchorKey,
  resolveNavigationPreviewSync,
  type LandmarkEligibility,
  type TurnNavigationItem,
} from '../../../../products/maka/workbench/app/turnNavigationCore';
import type { ConversationStatus } from '../../../../products/maka/workbench/app/sessionStatus';
import type { AttachmentFilePreview } from '../../../../products/maka/workbench/app/Attachments';
import type { ImagePreview } from '../../../../products/maka/workbench/app/ImageThumbnail';
import { latestToolActivity } from '../../../../products/maka/workbench/app/toolActivity';
import type { ToolActivity } from '../../../../products/maka/workbench/app/toolActivity';
import type {
  AgentHistoryAttachment,
  AgentHistoryChunk,
  AgentHistoryLandmark,
  AgentHistoryMatch,
  AgentHistorySearchPage,
  AgentMarkReadResult,
  AgentSession,
  AgentRunBackend,
  Cursor as HistoryCursor,
  HistoryField,
  HistoryPosition,
  HistoryRowAddress,
  HistoryOrder,
  HistoryTool,
  OperationReply,
  AgentPendingInteractions,
  AgentQueue,
  AgentCompactionProgress,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  createAttachmentDraft,
  type AttachmentEdit,
  type DraftAttachment,
} from '../../../../products/maka/workbench/app/attachmentDraft';
import {
  clearSessionReadingPosition,
  isConversationReadingPositionKnown,
  isMissingHistoryAnchorError,
  loadConversationReadingPosition,
  needsPrefixFillForRestore,
  peekConversationReadingPosition,
  resolveConversationRestoreTarget,
  saveSessionReadingPosition,
  type ConversationReadingPosition,
} from '../../../../products/maka/workbench/app/sessionScrollPosition';
import {
  createTranscriptRecovery,
  createWatchStreamProgressTracker,
  nextRunBackendOnExecution,
  nextRunBackendOnOpened,
  shouldObserveForRunBackend,
  transcriptErrorMessage,
  type SessionHistoryCache,
  type TranscriptRecoveryRun,
  type TranscriptState,
  type WatchStreamProgressTracker,
} from './sessionPoolCore';

type HistoryNavigation =
  | { kind: 'start' | 'tail' }
  | { kind: 'turn'; item: TurnNavigationItem }
  | { kind: 'message'; anchor: RecallAnchor };
type HistoryWindow = Pick<ConversationHistoryPage, 'before' | 'after'> & {
  through: number;
  identity: object;
  view: HistoryListView;
};
type HistoryListView = 'chat' | 'conversation';

export type Control = (method: string, input: any) => Promise<any>;
export type CachedHistoryPage = Omit<ConversationHistoryPage, 'through'> & { through: number };
export type ExternalPromptSendResult = 'sent' | 'blocked' | 'reported';
export type ConversationHandle = Omit<
  ComposerSession,
  'attachments' | 'modelDetails' | 'permissions' | 'projectMcp' | 'completion' | 'checklist'
> & {
  bakaCapsule(): BakaChatActions | null;
  details(): JSX.Element;
  inspectorInset(): number;
  inspectorSideBySide(): boolean;
  trajectoryWideDrawerOpen?(): boolean;
  attachments: AttachmentDraft;
  sendExternalPrompt(
    input: string | { text?: string; quotes?: QuoteRef[] },
  ): ExternalPromptSendResult;
  selectionAskMode(): SelectionAskMode;
  selectingMessages(): boolean;
  canReceiveForward(): boolean;
  forwardDraftQuotes: ForwardTarget['forwardDraftQuotes'];
  addDraftQuotes(quotes: readonly QuoteRef[]): boolean;
  goal: ReturnType<typeof createSessionGoal>;
  modelDetails(): ModelDetails;
  permissions: ReturnType<typeof createSessionPermissions>;
  projectMcp: ReturnType<typeof createProjectMcp>;
  compact(prompt?: string): Promise<void>;
  interactions(): AgentPendingInteractions;
  executionWaitMessage(): string;
  transcriptError(): string | null;
  reconnect(): void;
  attachmentMetadataFailed(): boolean;
  retryAttachmentMetadata(): void;
  activeTurn(): string | null;
  activityTurn(): string | null;
  flushDraft(): Promise<boolean>;
  flushDraftBackground(): void;
  hasUnsavedDraft(): boolean;
  needsLeaveFlush(): boolean;
  captureScrollPosition(): Promise<void>;
  focus(): void;
  /** A null target follows the current live turn; `reload` reads the tail again. */
  copyReply(argument?: string): Promise<boolean>;
  jumpLatest(turnId: string | null, reload?: boolean): void;
  navigateAdjacentTurn(direction: -1 | 1): void;
  refresh(): Promise<any>;
  sessionRevision(): number;
  workspaceUnavailable(): boolean;
  refreshWorkspace(): Promise<void>;
  reveal(anchor: RecallAnchor, current: () => boolean): Promise<void>;
  openFind?(initialQuery?: string): void;
  focusHistory(): void;
  focusActivity(turnId: string | null): void;
  stepSibling?(step: -1 | 1): void;
  /** The title its header shows, or null until the session metadata has loaded. */
  title(): string | null;
  sideSettled?(): boolean;
  submitFollowUp?(text: string): Promise<boolean>;
  /** Latest user/assistant messages for the fullscreen floating mini-preview. */
  recentMessages?(): readonly { id: string; role: 'user' | 'assistant'; text: string }[];
  /** Current viewport visibility snapshot for Baka choice cards. */
  newDiscovery?(): boolean;
  bakaChoiceVisibility?(): BakaChoiceVisibilitySnapshot;
  /** Key of the last choice card navigated to via card/strip controls. */
  lastFocusedBakaChoiceKey?(): string | null;
  /** Smoothly scrolls (and loads older history if needed) to an open Baka choice card. */
  jumpToBakaChoice?(choice: BakaOpenChoiceLike): Promise<void>;
  /** Dismisses every currently open Baka choice in this session without waking the Baka. */
  dismissAllBakaChoices?(): Promise<BakaChoiceDismissAllResult>;
};
// What the user can do about each reason the Host declined to continue.
const continuationRejected: Record<AgentContinuationRejection, MessageKey> = {
  closed: 'Maka is shutting down. Continue after it restarts.',
  archived: 'Restore this conversation to continue it.',
  busy: 'This conversation is busy or has queued messages. Continue once it is idle.',
  source_missing: 'There is no stopped response to continue.',
  source_changed:
    'The conversation changed after this response stopped. Send a new message instead.',
  source_not_terminal: 'Wait for this run to finish before continuing.',
  already_continued: 'This response has already been continued.',
  workspace_changed:
    'The workspace changed after this response stopped. Send a new message instead.',
  safety_check_failed: 'This response cannot be continued safely. Send a new message instead.',
};

type ConversationProps = {
  client: ScopedHost;
  forwardDestinations: ForwardDestinations;
  control: Control;
  continuationPending(): boolean;
  /** The Baka Session when the application knows it; `null` for none; `undefined` if unknown. */
  bakaSession?(): string | null | undefined;
  bakaChoiceActions?: BakaChoiceDispatcher;
  bakaOpenChoices?(): readonly BakaOpenChoiceLike[];
  onBakaChoiceSettled?(sequence: number, choiceId: string): void;
  fork(action: Extract<SessionAction, { kind: 'fork' }>): Promise<void>;
  changeSession?(action: SessionAction): Promise<void>;
  sessionActionBusy?(): boolean;
  /** Real split-pane opener (never a replace-in-place fallback). */
  openBeside?(sessionId: string): void;
  besideSessionIds?(): readonly string[];
  regenerate?(action: Extract<SessionAction, { kind: 'fork' }>, text: string): Promise<boolean>;
  /** The message this conversation was opened to send, before `takePrefill` takes it. */
  firstMessage?(): {
    text: string;
    quotes?: readonly QuoteRef[];
    files?: readonly { name: string; bytes: number; image?: boolean }[];
  } | null;
  takePrefill?(available: boolean): {
    text: string;
    send: boolean;
    files?: StagedFile[];
    first?: boolean;
    quotes?: readonly QuoteRef[];
  } | null;
  commands(): void;
  openRecall?(initialQuery?: string): void;
  openRole?(
    role: NonNullable<AgentSession['appliedRole']>,
    backend: AgentSession['backend'] | null | undefined,
  ): void;
  connectionLost(): boolean;
  visible(): boolean;
  foreground(): boolean;
  browser(): BrowserHeader;
  files?(): void;
  toggleFiles?(): void;
  filesOpen?(): boolean;
  changes?(): void;
  stage?(): { open: boolean; toggle(): void } | undefined;
  activeStageContext?(): StageActiveContext | null;
  activeWorktree?(): string | null;
  selectWorktree?(worktreePath: string | null): void;
  sources?(): readonly WorkspaceSourceItem[];
  openChangesWithWorktree?(worktreePath?: string | null): void;
  openLaunchpad?(): void;
  openPullRequest?(target: Omit<WorkspacePullRequestTarget, 'sessionId'>): void;
  filesOpener(node: ViewRef): void;
  previewImage(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  openLink(target: string, restoreFocus: () => boolean, sourceSessionId?: string): Promise<void>;
  openSessionBeside?(sessionId: string): void;
  /** With `compact`, a side question's card: only what was asked in it shows. */
  side?: boolean;
  /** Opens the card where a side question is asked beside this conversation. */
  askBeside?(request: SideQuestionRequest): void;
  openSideQuestion?(sessionId: string): void;
  /** The side question whose card is open beside this conversation. */
  sideQuestionId?(): string | null;
  /** Passages quoted by a not-yet-sent side question card open beside this conversation. */
  pendingSideQuotes?(): readonly QuoteRef[];
  knownSession?(sessionId: string): AgentSession | undefined;
  rootName?(rootId: string): string;
  /** Opens a conversation in this pane, for when no side pane fits. */
  openSessionHere?(sessionId: string): void;
  openHomeRoom?(sessionId: string): void;
  attach(handle: ConversationHandle): void;
  detach(handle: ConversationHandle): void;
  focusComposer(): void;
  stopAction(): () => void;
  /** Starts the Baka over; offered only on the Baka's own conversation. */
  restartBaka?(): Promise<void>;
  /** Replaces the plain title on Baka conversations when multiple computers are available. */
  bakaHeaderSlot?(): JSX.Element | undefined;
  bakaPanel?: import('../../../../products/maka/workbench/app/bakaWorkbench').BakaWorkbench['panel'];
  bakaCapsuleInset?: number;
  chooseModel?(): void;
  /** Opens the Automations workspace scoped to this conversation. */
  openAutomations?(sessionId: string): void;
  /** Shows only the latest exchange, as tall as its content, with no header. */
  compact?: boolean;
  /** Reports whether this transcript currently owns notEditing Alt+Up/Down turn navigation. */
  onTurnNavActive?(active: boolean): void;
  /** Shared tail-page SWR cache and hover prefetch coordinator. */
  historyCache?: SessionHistoryCache<CachedHistoryPage>;
  /** True while this session is staging off-paint ahead of an atomic reveal. */
  staging?(): boolean;
  /** Fires once after initial rows and opening scroll settle so the host can reveal atomically. */
  onVisualReady?(sessionId: string): void;
  /** Optimistically clears sidebar unread state when markRead is dispatched; returns a rollback callback. */
  onMarkReadStart?(sessionId: string, target: OptimisticMarkRead): (() => void) | void;
  /** Writes back the authoritative session returned by markRead to sidebar stores. */
  onSessionRead?(session: AgentSession): void;
};
function indexRows(items: readonly Row[]) {
  const byId = new Map<string, Row>();
  const byMessage = new Map<string, Row>();
  for (const row of items) {
    const id = stableRowId(row);
    // The result supplies current content at the original tool call's seat.
    if (!byId.has(id) || !row.tool?.call || row.tool.result) byId.set(id, row);
    if (
      row.messageId !== undefined &&
      (row.position === undefined || row.position.kind === 'live')
    ) {
      const message = `${row.messageId}/${row.field}`;
      if (!byMessage.has(message)) byMessage.set(message, row);
    }
  }
  return { byId, byMessage };
}
// Rows share the composer's column: at most 800 wide, centered. The terminal's
// scroll bar takes a cell of the right margin.
const readingColumn = {
  width: '100%',
  maxWidth: 800,
  alignSelf: 'center',
  paddingLeft: 16,
  paddingRight: platform.idiom === 'terminal' ? 24 : 16,
} as const;
const ANCHOR_INSET = 12;
const HISTORY_PADDING = platform.idiom === 'desktop' ? 52 : 16;
const PLACING_INTERVAL = 50;
const PLACING_LOOKS = 20;
const sharedDocumentTargetsCache = createDocumentTargetsCache();

type ChatReadPosition =
  | { kind: 'message'; id: string }
  | { kind: 'start' }
  | { kind: 'reply'; through: number; latest: number };
type ChatBoundary = ReadBoundary | { kind: 'reply'; through: number; latest: number };
type ChatVisit = UnreadVisitPhase<ChatReadPosition, ChatBoundary>;

export function Conversation(props: ConversationProps) {
  const historyPadding = props.compact ? 16 : platform.idiom === 'terminal' ? 0 : HISTORY_PADDING;
  const host = useHost();
  const plugins = viewRuntimeContext();
  const focused = signal(false);
  const client = props.client;
  const sessionId = client.sessionId;
  const historyWidth = signal(0);
  const hasRailRoom = () => platform.idiom === 'terminal' || historyWidth() >= 400;
  const historyRows = signal(new HistoryRows(), { equals: false });
  const rows = () => historyRows().ordered;
  const loadedOpening = (turnId: string | undefined) => {
    if (turnId === undefined) return null;
    const current = historyRows();
    const turn = current.byTurn.get(turnId);
    if (!turn) return null;
    const start = current.index(turn[0]);
    for (let index = start - 1; index >= 0; index--) {
      if (historyTurnKey(current.ordered[index]) !== undefined)
        return openingUserMessage(turn, turnId, null);
    }
    return openingUserMessage(turn, turnId, historyWindow()?.before);
  };
  const reading = signal<'chat' | 'trajectory'>('chat');
  const overlay = new TranscriptOverlay();
  const publishedOverlay = signal(overlay, { equals: false });
  const publishOverlay = () => publishedOverlay.set(overlay);
  const transient = computed(() =>
    publishedOverlay().snapshot(reading() === 'chat' ? historyRows().byTurn : undefined),
  );
  const live = computed(() => transient().rows);
  const toolActivity = computed(() => transient().tools);
  const parts = computed(() => transient().parts);
  const liveRecovery = computed(() => transient().recovery);
  const liveRecoveryLabel = () => {
    const recovery = liveRecovery();
    if (!recovery || stoppingRun() !== null) return null;
    return recovery.kind === 'transport_fallback'
      ? tr('Connection interrupted · continuing over fallback')
      : tr('Response interrupted · retrying');
  };
  const pendingMessages = signal<Row[]>([]);
  const queued = signal<AgentQueue | null>(null);
  // Held messages wait for the user's next message; they do not keep the Session busy.
  const runnableQueued = () => queued()?.entries.some((entry) => entry.kind !== 'held') ?? false;
  const title = signal<string | null>(null);
  const displayTitle = () =>
    props.bakaSession?.() === sessionId && !title() ? tr('Baka') : title();
  const parentSessionId = signal<string | null>(
    props.knownSession?.(sessionId)?.parentSessionId ?? null,
  );
  const archived = signal(false);
  const run = signal<ConversationStatus>('loading');
  const runId = signal<RunId | null>(null);
  const runBackend = signal<AgentRunBackend | null>(null);
  const toolProgressById = computed(
    () =>
      new Map(
        toolActivity()
          .filter((item) => item.runId === runId())
          .map((item) => [item.toolUseId, item.phase] as const),
      ),
  );
  const toolProgress = (id: string) => toolProgressById().get(id) ?? null;
  const compacting = signal<AgentCompactionProgress | null>(null);
  const latestRunId = signal<RunId | null>(null);
  const execution = signal<AgentExecution | null>(null);
  const continuing = signal(false);
  const confirmingContinuation = () => continuing() || props.continuationPending();
  const executionRevision = signal(0);
  const stoppingRun = signal<RunId | null>(null);
  let stopSequence = 0;
  let pendingStop: Promise<boolean> | null = null;
  const stopping = () => runId() !== null && stoppingRun() === runId();
  const sessionRevision = signal(0);
  const workspace = signal('');
  const workspaceUnavailable = signal(false);
  let workspaceCheck = 0;
  const refreshWorkspace = async () => {
    const check = ++workspaceCheck;
    if (props.bakaSession?.() === sessionId) {
      workspaceUnavailable.set(false);
      return;
    }
    const available = await host.query('agent', 'sessionWorkspaceAvailable', { sessionId });
    if (alive && check === workspaceCheck) workspaceUnavailable.set(!available);
  };
  const permissions = createSessionPermissions(host, sessionId, props.control);
  const goal = createSessionGoal(host, sessionId, props.control, permissions, () => goalBackend());
  const projectMcp = createProjectMcp(host, sessionId, props.control, {
    resuming: () => {
      const state = execution()?.state;
      return state?.kind === 'waiting' && state.authorityUnavailable === true;
    },
  });
  let lastMcpProbeKey = '';
  effect(() => {
    const current = permissions.snapshot();
    const unavailable = workspaceUnavailable();
    if (!current || unavailable) return;
    if (current.permissions.access === 'read_only') {
      lastMcpProbeKey = '';
      projectMcp.dismiss();
      return;
    }
    const key = `${current.workspace.path}\0${current.workspace.worktree ?? ''}\0${current.permissions.access}`;
    if (key === lastMcpProbeKey) return;
    lastMcpProbeKey = key;
    void projectMcp.check().catch((reason) => {
      if (!alive) return;
      if (lastMcpProbeKey === key) lastMcpProbeKey = '';
      report(reason, 'Could not load project MCP servers.');
    });
  });
  let lastMcpAuthorityWaitKey = '';
  effect(() => {
    const current = permissions.snapshot();
    const shouldProbe = shouldProbeProjectMcpOnAuthorityWait({
      state: execution()?.state,
      workspaceUnavailable: workspaceUnavailable(),
      isBaka: props.bakaSession?.() === sessionId,
      access: current?.permissions.access,
    });
    if (!shouldProbe) {
      lastMcpAuthorityWaitKey = '';
      return;
    }
    const key = `${latestRunId() ?? ''}\0${current?.workspace.path ?? ''}\0${current?.workspace.worktree ?? ''}`;
    if (key === lastMcpAuthorityWaitKey) return;
    lastMcpAuthorityWaitKey = key;
    void projectMcp.check().catch((reason) => {
      if (!alive) return;
      if (lastMcpAuthorityWaitKey === key) lastMcpAuthorityWaitKey = '';
      report(reason, 'Could not load project MCP servers.');
    });
  });
  const runTurn = signal<string | null>(null);
  const lastCompletedTurn = signal<string | null>(null);
  const backend = signal<BackendIdentity>(null);
  const interactions = signal<AgentPendingInteractions>({
    revision: -1,
    entries: [],
  });
  let interactionsFromStream = false;
  const error = createText();
  const ready = signal(false);
  const transcriptStatus = signal<TranscriptState<UiText>>({ kind: 'loading' });
  const connected = () => transcriptStatus().kind === 'live' && !props.connectionLost();
  const showHistoryLoading = delayed(() => !ready() && transcriptStatus().kind !== 'failed');
  const historyWindow = signal<HistoryWindow | null>(null);
  const atHistoryTail = () => historyWindow()?.after === null;
  const visibleRows = signal<ReadonlySet<string>>(new Set());
  const readState = signal<{
    revision: number;
    through: number;
    hasUnread: boolean;
    tailMessageId: string | null;
    lastReadMessageId: string | null;
  }>({
    revision: -1,
    through: 0,
    hasUnread: false,
    tailMessageId: null,
    lastReadMessageId: null,
  });
  const readExposure = signal<object>({});
  const changedReadExposure = () => {
    if (readState().hasUnread) readExposure.set({});
  };
  const acknowledging = signal(false);
  const landmarks = signal<{ through: number; items: AgentHistoryLandmark[] }>({
    through: 0,
    items: [],
  });
  const historyFollowPaused = signal(false);
  const visibleTurns = signal<ReadonlySet<string>>(new Set());
  const visibleTurn = () => visibleTurns().values().next().value ?? null;
  const navigation = signal<HistoryNavigation | null>(null);
  const navigatingTurn = computed(() => {
    const target = navigation();
    return target?.kind === 'turn' ? target.item.turnKey : null;
  });
  const attachmentMetadataFailed = signal(false);
  const attachmentMetadataReads = new Set<string>();
  const draft = signal('');
  const quotes = signal<QuoteRef[]>([]);
  const focusedQuote = signal<number | null>(null);
  const selectionScrollTick = signal(0);
  const draftReady = signal(false);
  const draftReloading = signal(false);
  const savingFailed = signal(false);
  const savingForward = signal(false);
  const unresolved = signal<SendOperation[]>([]);
  type ComposerDraftEdit = AttachmentEdit & { text: string; quotes: QuoteRef[] };
  type FrozenSend = {
    id: string;
    text: string;
    files: DraftAttachment[];
    edit: ComposerDraftEdit;
    selection: ReturnType<typeof sendSelection>;
    revision?: number;
  };
  type FreezeState =
    | { kind: 'idle' }
    | { kind: 'reserving'; frozen: FrozenSend }
    | { kind: 'failed'; frozen: FrozenSend; error: UiText };
  const freezeState = signal<FreezeState>({ kind: 'idle' });
  const checkingModel = signal(false);
  const sending = () => freezeState().kind === 'reserving' || checkingModel();
  const activeSends = signal<Map<string, FrozenSend>>(new Map());
  // A message that starts a run is shown in the conversation as it is sent,
  // before the Host has saved or accepted it; one sent into a running run waits
  // in the composer's list. `settledSends` are the active sends whose accepted
  // row took over.
  const settledSends = signal<ReadonlySet<string>>(new Set());
  const startsRun = (frozen: FrozenSend) => frozen.selection.expectedRunId === undefined;
  type OptimisticAttachment = {
    name: string;
    bytes: number;
    mimeType?: string;
    image?: boolean;
  };
  // Local optimistic user rows carry the full text from byte zero, so they lay
  // out in the same Markdown/plain form as their saved transcript row.
  const localUserRow = (input: {
    key: string;
    messageId: string;
    text: string;
    quotes?: readonly QuoteRef[];
    files?: readonly OptimisticAttachment[];
  }): Row => ({
    key: input.key,
    quotes: input.quotes ? [...input.quotes] : [],
    messageId: input.messageId,
    field: 'body',
    role: 'user',
    text: input.text,
    prefix: true,
    attachments: (input.files ?? []).map((file): AgentHistoryAttachment => {
      const isImage = file.image === true || (file.mimeType?.startsWith('image/') ?? false);
      return {
        name: file.name,
        mimeType: file.mimeType ?? (isImage ? 'image/*' : ''),
        bytes: file.bytes,
        kind: isImage ? 'image' : 'other',
      };
    }),
  });
  // A conversation opened to send a message shows it from its first frame, while
  // its draft and model are still being read; the send itself takes over from it.
  const opening = signal(props.firstMessage?.() ?? null);
  // Opened to send, the conversation comes in over the page it was sent from
  // instead of replacing it in one frame.
  const openingFade = untracked(opening) !== null && !reduceMotion();
  const arriving = createAnimatedValue(openingFade ? 0 : 1);
  if (openingFade) void arriving.timing(1, { duration: 200, easing: 'easeOut' });
  cleanup(() => arriving.stop());
  const outgoing = computed<Row[]>(() => {
    const freezing = freezeState();
    const first = opening();
    if (first !== null)
      return [
        localUserRow({
          key: 'pending/local/opening',
          messageId: 'local/opening',
          text: first.text,
          quotes: first.quotes,
          files: first.files,
        }),
      ];
    return unsettledSends(
      freezing.kind === 'reserving' ? freezing.frozen : undefined,
      activeSends(),
      settledSends(),
    )
      .filter(startsRun)
      .map((frozen) =>
        localUserRow({
          key: `pending/local/${frozen.id}`,
          messageId: `local/${frozen.id}`,
          text: frozen.text,
          quotes: frozen.edit.quotes,
          files: frozen.files,
        }),
      );
  });
  const shownPending = () => [...pendingMessages(), ...outgoing()];
  const sendErrors = signal<Map<string, UiText>>(new Map());
  const checkingSends = signal<Set<string>>(new Set());
  const restoringSends = signal<Set<string>>(new Set());
  const sendDeliveries = signal<Map<string, SendDelivery>>(new Map());
  let sendSequence = 0;
  const receiptsKnown = signal(false);
  const recovering = signal(false);
  const notice = createTransientText();
  const trajectoryQuery = signal('');
  const trajectoryRange = signal<TrajectorySelection | null>(null);
  const trajectoryDurationMode = signal(false);
  const trajectoryFiltering = () => !!trajectoryQuery().trim();
  const trajectoryCollapsed = signal<ReadonlySet<string>>(new Set());
  const trajectoryCollapsedTools = signal<ReadonlySet<string>>(new Set());
  const trajectorySelection = signal<string | null>(null);
  const trajectorySideBySide = signal(false);
  const trajectoryContainerWidth = signal(0);
  const trajectoryRequestTab = signal<RequestContextTab>('overview');
  const trajectorySurfaceMode = signal<RequestContextSurfaceMode>('docked');
  const trajectoryDockedWidth = signal(DOCKED_DEFAULT_WIDTH);
  const trajectoryResizing = signal(false);
  // In the Baka Session, Chat shows what the Baka told the user (SendUser); its own
  // replies and steps stay in Trajectory.
  const baka = createBakaTranscript(host, sessionId, () => props.bakaSession?.());
  const bakaChoiceActions =
    props.bakaChoiceActions ??
    createBakaChoiceDispatcher((method, payload) => host.control(method, payload));
  const patchBakaChoiceSettlement = (
    sequence: number,
    choiceId: string,
    resolution: BakaChoiceResolutionLike,
    turnId: string | null,
  ) => {
    baka.applyChoiceResolution(
      sequence,
      choiceId,
      {
        selectedOptionIds: [...resolution.selectedOptionIds],
        selectedLabels: [...resolution.selectedLabels],
        note: resolution.note ?? undefined,
        resolvedAt: resolution.resolvedAt,
        messageId: resolution.messageId ?? undefined,
        turnId: resolution.turnId ?? undefined,
        dismissedBy: resolution.dismissedBy ?? undefined,
      },
      turnId,
    );
    props.onBakaChoiceSettled?.(sequence, choiceId);
  };
  // A Baka that was replaced is a Baka only as an archived record of what it told the user.
  // Restored, it is an ordinary conversation again: it holds no SendUser, so its own
  // replies must show in Chat.
  const formerBaka = () =>
    baka.identity() === 'baka' && (props.bakaSession?.() ?? sessionId) !== sessionId;
  const bakaView = (): 'unknown' | 'baka' | 'ordinary' => {
    const identity = baka.identity();
    return formerBaka() && ready() && !archived() ? 'ordinary' : identity;
  };
  // Memoize by value so watchBakaOutbox readThrough ticks do not restart inspector effects.
  const stableBakaView = computed(() => bakaView());
  const canStar = computed(
    () => !props.compact && hasRailRoom() && stableBakaView() === 'ordinary',
  );
  const importantReplies = useImportantReplies(
    host,
    sessionId,
    () => canStar() && connected(),
    (position, starred) => props.control('setReplyStarred', { sessionId, position, starred }),
  );
  const stableBakaTurns = computed(() => baka.turns());
  const bakaMain = () =>
    bakaView() === 'baka' &&
    !props.compact &&
    !props.side &&
    (platform.idiom === 'desktop' || platform.idiom === 'mac') &&
    platform.os !== 'web';
  const bakaMainChat = () => bakaMain() && reading() === 'chat';
  const historyEnd = createHistoryEnd({ signal, untracked });
  const { readingSize, readingSizeMeasured, historyBelow, historyAwayFromEnd } = historyEnd;
  const readingRowWidth = () =>
    readingSizeMeasured()
      ? Math.max(
          0,
          Math.min(readingSize().width, readingColumn.maxWidth) -
            readingColumn.paddingLeft -
            readingColumn.paddingRight,
        )
      : 0;
  let historyLayoutMeasured = false;
  let historyScrollInput: 'idle' | 'pending' | 'dragging' = 'idle';
  const highlightedAnchor = signal<string | null>(null);
  const highlightedBakaSequence = signal<number | null>(null);
  let bakaSequenceHighlight: ReturnType<typeof setTimeout> | undefined;
  const bakaMessageNodes = new Map<number, ViewRef>();
  let bakaReplyJumpSeq = 0;
  let pendingBakaReplyRefine: { sequence: number; jumpSeq: number } | null = null;
  let bakaReplyRefineTimer: ReturnType<typeof setTimeout> | undefined;
  type ReturnJumpTarget = {
    wasAtTail: boolean;
    entryKey: string | null;
    offset: number;
    anchor: { position: HistoryRowAddress; field: HistoryField } | null;
  };
  const returnJumpTarget = signal<ReturnJumpTarget | null>(null);
  cleanup(() => {
    clearTimeout(bakaSequenceHighlight);
    clearTimeout(bakaReplyRefineTimer);
  });
  let anchorHighlight: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(anchorHighlight));
  const innerReader = signal<string | null>(null);
  // The process group whose activity list last reported its end.
  const readerAtEnd = signal<string | null>(null);
  const metrics = signal<any>(null);
  const turnStates = new Map<string, TurnViewState>();
  const quietGroupStates = new Map<string, Signal<boolean>>();
  const turnPages = new Map<
    string,
    { through: number; after: HistoryCursor | null; task?: Promise<void>; wanted?: number }
  >();
  type StepDirection = 'before' | 'after';
  type StepWindow = {
    before: HistoryCursor | null;
    after: HistoryCursor | null;
    last: HistoryCursor | null;
    through: number;
    reading: boolean;
    pending?: StepDirection;
    seek?: StepDirection;
  };
  const stepWindows = new Map<string, StepWindow>();
  const groupStates = new Map<string, GroupViewState>();
  const rowStates = new Map<string, MessageViewState>();
  const turnState = (id: string) => {
    let state = turnStates.get(id);
    if (!state) {
      state = {
        expanded: signal<boolean | null>(null),
        ran: false,
      };
      turnStates.set(id, state);
    }
    return state;
  };
  const quietGroupState = (key: string) => {
    let open = quietGroupStates.get(key);
    if (!open) {
      open = signal(false);
      quietGroupStates.set(key, open);
    }
    return open;
  };
  const groupState = (key: string) => {
    let state = groupStates.get(key);
    if (!state) {
      state = {
        open: signal(false),
        following: signal(false),
        offset: new AnimatedValue(0),
        measured: new Map(),
        lease: 0,
        visibleRows: signal<ReadonlySet<string>>(new Set()),
        rowNodes: new Map<string, ViewRef>(),
      };
      groupStates.set(key, state);
    }
    return state;
  };
  const rowState = (id: string) => {
    let state = rowStates.get(id);
    if (!state) {
      state = {
        expanded: signal(false),
        sourceMode: signal(false),
        edit: signal<InlineEdit | null>(null),
      };
      rowStates.set(id, state);
    }
    return state;
  };
  const liveMotion = createLiveRowTracker();
  const liveRows = computed(() => indexRows(live()));
  effect(() => {
    const liveIds = liveRows().byId.keys();
    const pendingIds = shownPending().map(stableRowId);
    liveMotion.observeLive(liveIds);
    liveMotion.observeLive(pendingIds);
  });
  const currentRow = (id: string) =>
    historyRows().byId.get(id) ??
    liveRows().byId.get(id) ??
    shownPending().find((row) => stableRowId(row) === id);
  const processLive = computed<readonly ProcessRow[]>(() => (atHistoryTail() ? live() : []), {
    equals: sameProcessRows,
  });
  const processActivity = computed<readonly ProcessActivity[]>(
    () => (atHistoryTail() ? toolActivity() : []),
    {
      equals: sameProcessActivity,
    },
  );
  const activity = computed<LiveActivity>(
    () => {
      const wait = waitActivity(run(), execution(), interactions().entries.length > 0);
      if (wait) return { kind: wait, detail: '' };
      let latest: { part: LivePart; row: Row; sequence: number } | undefined;
      for (const part of parts()) {
        if (part.runId !== runId()) continue;
        const message = `${part.messageId}/${part.field}`;
        const row = liveRows().byMessage.get(message) ?? historyRows().byMessage.get(message);
        if (!row || row.closedAt != null) continue;
        const sequence = Math.max(part.startSequence, row.sequence ?? 0);
        if (!latest || sequence > latest.sequence) latest = { part, row, sequence };
      }
      const currentPreview = live()
        .filter((row) => row.preview && row.runId === runId() && row.closedAt === null)
        .at(-1);
      if (currentPreview)
        return currentPreview.field === 'body'
          ? { kind: 'response', detail: '', rowId: stableRowId(currentPreview) }
          : {
              kind: 'thinking',
              detail: thinkingSummary(currentPreview.text),
              rowId: stableRowId(currentPreview),
            };
      if (!latest) return { kind: 'working', detail: '' };
      if (latest.part.field === 'body')
        return { kind: 'response', detail: '', rowId: stableRowId(latest.row) };
      return {
        kind: 'thinking',
        rowId: stableRowId(latest.row),
        detail: thinkingSummary(latest.row.text),
      };
    },
    {
      equals: (left, right) =>
        left.kind === right.kind && left.detail === right.detail && left.rowId === right.rowId,
    },
  );
  const answerTurn = computed(() => {
    if (!atHistoryTail() || reading() !== 'chat' || bakaView() !== 'ordinary') return null;
    // A successful end can arrive before history marks the final answer.
    if (runId() === null) return lastCompletedTurn();
    return run() === 'running' ? runTurn() : null;
  });
  type Section = { turns: readonly string[]; rows: readonly Row[] };
  const durableSections = computed((previous: Map<string, Section> | undefined) => {
    const canonical = historyRows();
    const ordered = canonical.ordered;
    const sections = new Map<string, Section>();
    for (let start = 0; start < ordered.length; ) {
      const first = ordered[start];
      const turnKey = historyTurnKey(first);
      const turn = turnKey === undefined ? undefined : canonical.byTurn.get(turnKey);
      if (turnKey !== undefined && turn && ordered[start + turn.length - 1] === turn.at(-1)) {
        const old = previous?.get(turnKey);
        sections.set(turnKey, old?.rows === turn ? old : { turns: [turnKey], rows: turn });
        start += turn.length;
        continue;
      }
      const turns = new Set<string>();
      let end = start + 1;
      for (let index = start; index < end; ) {
        const row = ordered[index];
        const key = historyTurnKey(row);
        if (key === undefined) {
          // Consecutive failures without a turn still share a presentation boundary.
          if (
            index + 1 === end &&
            end < ordered.length &&
            historyTurnKey(ordered[end]) === undefined
          )
            end++;
          index++;
          continue;
        }
        const turn = canonical.byTurn.get(key)!;
        if (!turns.has(key)) {
          turns.add(key);
          end = Math.max(end, canonical.index(turn.at(-1)!) + 1);
        }
        index +=
          ordered[index + turn.length - 1] === turn.at(-1) && row === turn[0] ? turn.length : 1;
      }
      const key = historyTurnKey(first) ?? first.key;
      const old = previous?.get(key);
      const rows = ordered.slice(start, end);
      sections.set(
        key,
        old?.rows.length === rows.length && old.rows.every((row, index) => row === rows[index])
          ? old
          : { turns: [...turns], rows },
      );
      start = end;
    }
    return sections;
  });
  const settledSections = new WeakMap<
    Section,
    { followed: boolean; projection: ProcessProjection }
  >();
  let priorByTurn = new Map<string, ProcessProjection>();
  let lastLive:
    | {
        sections: Section[];
        live: readonly ProcessRow[];
        activity: readonly ProcessActivity[];
        pending: readonly Row[];
        active: string | null;
        answer: string | null;
        projection: ProcessProjection;
      }
    | undefined;
  let projectedWindow: HistoryRows | undefined;
  const projectionSections = computed(() => {
    const canonical = historyRows();
    if (projectedWindow !== canonical) {
      projectedWindow = canonical;
      lastLive = undefined;
      priorByTurn.clear();
    }
    const sections = [...durableSections().values()];
    const live = processLive();
    const activity = processActivity();
    const pending = atHistoryTail()
      ? shownPending()
      : historyWindow() === null && opening() !== null
        ? outgoing()
        : undefined;
    const active = runId() === null ? null : runTurn();
    const answer = answerTurn();
    // A live preview, including a late one, belongs to the same ordered
    // suffix as its first durable fact.
    let liveStart = sections.length;
    if (active !== null || answer !== null || live.length || activity.length) {
      const liveTurns = new Set([
        active,
        answer,
        ...live.map(historyTurnKey),
        ...activity.map((row) => row.turnId),
      ]);
      const first = sections.findIndex((section) =>
        section.turns.some((key) => liveTurns.has(key)),
      );
      if (first >= 0) liveStart = first;
    }
    const output: ProcessProjection[] = [];
    for (let index = 0; index < liveStart; index++) {
      const section = sections[index];
      const followed =
        index + 1 < sections.length ||
        live.length > 0 ||
        activity.length > 0 ||
        Boolean(pending?.length);
      const cached = settledSections.get(section);
      if (cached?.followed === followed) {
        output.push(cached.projection);
        continue;
      }
      const prior = section.turns.map((key) => priorByTurn.get(key)).find((part) => part);
      const projected = projectProcessGroups({
        rows: orderProcessRows(section.rows),
        toolActivity: [],
        activeTurnId: null,
        previous: prior?.entries,
        followed,
      });
      settledSections.set(section, { followed, projection: projected });
      output.push(projected);
    }
    if (
      liveStart < sections.length ||
      live.length ||
      activity.length ||
      pending?.length ||
      active !== null
    ) {
      const suffix = sections.slice(liveStart);
      const queued = pending ?? [];
      const prior = lastLive;
      if (
        prior &&
        prior.live === live &&
        prior.activity === activity &&
        (prior.pending === pending || (!prior.pending.length && !queued.length)) &&
        prior.active === active &&
        prior.answer === answer &&
        prior.sections.length === suffix.length &&
        prior.sections.every((section, index) => section === suffix[index])
      ) {
        output.push(prior.projection);
      } else {
        const projected = projectProcessGroups({
          rows: [
            ...orderProcessRows([...suffix.flatMap((section) => section.rows), ...live]),
            ...queued,
          ],
          toolActivity: activity,
          activeTurnId: active,
          answerTurnId: answer,
          previous:
            prior?.projection.entries ??
            (suffix[0]?.turns[0] ? priorByTurn.get(suffix[0].turns[0])?.entries : undefined),
        });
        lastLive = {
          sections: suffix,
          live,
          activity,
          pending: queued,
          active,
          answer,
          projection: projected,
        };
        output.push(projected);
      }
    } else lastLive = undefined;
    priorByTurn = new Map();
    for (const part of output) for (const key of part.turns.keys()) priorByTurn.set(key, part);
    return output;
  });
  const sectionsByTurn = computed(() => {
    const byTurn = new Map<string, ProcessProjection>();
    for (const section of projectionSections())
      for (const key of section.turns.keys()) byTurn.set(key, section);
    return byTurn;
  });
  const projection = (): ProcessProjection => {
    const entries: ProcessEntry[] = [];
    const turns = new Map<string, TurnPresentation>();
    const rowsById = new Map<string, ProcessRow>();
    const toolTiming = new Map<string, ToolRowTiming>();
    for (const section of projectionSections()) {
      entries.push(...section.entries);
      for (const [key, turn] of section.turns) turns.set(key, turn);
      for (const [id, row] of section.rowsById) rowsById.set(id, row);
      for (const [id, timing] of section.toolTiming) {
        const prev = toolTiming.get(id);
        if (!prev) {
          toolTiming.set(id, { ...timing });
        } else {
          if (
            timing.startedAt != null &&
            (prev.startedAt == null || timing.startedAt < prev.startedAt)
          ) {
            prev.startedAt = timing.startedAt;
          }
          if (
            timing.finishedAt != null &&
            (prev.finishedAt == null || timing.finishedAt > prev.finishedAt)
          ) {
            prev.finishedAt = timing.finishedAt;
          }
        }
      }
    }
    return { entries, turns, rowsById, toolTiming };
  };
  const projectedSection = (key: string) => sectionsByTurn().get(key);
  const projectedTurn = (key: string) => projectedSection(key)?.turns.get(key);
  // Origins belong to durable inputs and the queue, not token-driven previews.
  const senderIds = computed(
    () => {
      const ids = new Set(historyRows().senderIds);
      for (const entry of queued()?.entries ?? []) {
        const id = senderSession(entry.origin);
        if (id !== null) ids.add(id);
      }
      return ids;
    },
    { equals: (left, right) => left.size === right.size && [...left].every((id) => right.has(id)) },
  );
  // A worker or sender opens beside this conversation when a side pane fits, otherwise in
  // this pane (the Baka stays pinned in the sidebar to switch back).
  // Side questions asked beside this conversation's replies. Its lists leave
  // them out, so they are read here for the replies that show them.
  const sideQuestions = signal<AgentSession[]>([]);
  // What each side question quotes, read once from its first message: the
  // branch records where it was asked, not about which words. A passage
  // gathered as this view was open names its reply's turn; the history does
  // not, so quotes read from it are looked for in the reply asked beside.
  const sideQuotes = signal<ReadonlyMap<string, readonly SideQuote[]>>(new Map());
  const loadingSideQuotes = new Set<string>();
  // Aggregates inline-matched mark ids across every row in a multi-row turn so a
  // quote matched on an earlier row suppresses duplicate bottom SideNotes on the anchor row.
  const turnRowMarks = new Map<string, Map<string, ReadonlySet<string>>>();
  const rowMarkTurn = new Map<string, string>();
  const turnMarksVersion = signal(0);
  const sameIdSet = (left: ReadonlySet<string> | undefined, right: ReadonlySet<string>) =>
    left !== undefined && left.size === right.size && [...right].every((id) => left.has(id));
  const reportRowMarks = (turnId: string | undefined, rowKey: string, ids: ReadonlySet<string>) => {
    let changed = false;
    const prevTurn = rowMarkTurn.get(rowKey);
    if (prevTurn && (prevTurn !== turnId || ids.size === 0)) {
      const prevByRow = turnRowMarks.get(prevTurn);
      if (prevByRow?.delete(rowKey)) {
        changed = true;
        if (prevByRow.size === 0) turnRowMarks.delete(prevTurn);
      }
      if (ids.size === 0 || !turnId) rowMarkTurn.delete(rowKey);
    }
    if (turnId && ids.size > 0) {
      let byRow = turnRowMarks.get(turnId);
      if (!sameIdSet(byRow?.get(rowKey), ids)) {
        if (!byRow) {
          byRow = new Map();
          turnRowMarks.set(turnId, byRow);
        }
        byRow.set(rowKey, ids);
        rowMarkTurn.set(rowKey, turnId);
        changed = true;
      }
    }
    if (changed) turnMarksVersion.set(untracked(turnMarksVersion) + 1);
  };
  const markedInTurn = (turnId: string | undefined, local: ReadonlySet<string>) => {
    turnMarksVersion();
    const byRow = turnId ? turnRowMarks.get(turnId) : undefined;
    if (!byRow || byRow.size === 0) return local;
    const merged = new Set(local);
    for (const ids of byRow.values()) for (const id of ids) merged.add(id);
    return merged;
  };
  const loadSideQuotes = async (sessions: readonly AgentSession[]) => {
    for (const session of sessions) {
      if (!alive) return;
      if (sideQuotes().has(session.id) || loadingSideQuotes.has(session.id)) continue;
      loadingSideQuotes.add(session.id);
      let loaded: SideQuote[] | null = null;
      try {
        const readPage = (through: number | null, position: HistoryPosition) =>
          host.query('agent', 'history', {
            sessionId: session.id,
            through,
            position,
            includeThinking: false,
            view: 'conversation',
          });
        let first: AgentHistoryChunk | undefined;
        let position: HistoryPosition = { kind: 'tail' };
        let through: number | null = null;
        for (let pages = 0; pages < 8; pages += 1) {
          const page = await readPage(through, position);
          if (!alive) return;
          if (page.kind !== 'ready') break;
          const liveUser = page.chunks.find(
            (chunk) =>
              chunk.role === 'user' && chunk.position.kind === 'live' && chunk.offset === 0,
          );
          if (liveUser) first = liveUser;
          const earliest = page.chunks[0];
          if (!page.before || !earliest || earliest.position.kind !== 'live') break;
          through = page.through;
          position = { kind: 'before', cursor: page.before };
        }
        if (first) {
          loaded = sideQuotesFromHistory(first.quotes ?? [], sessionId);
        }
      } catch (reason) {
        console.warn("A side question's quotes were not read:", reason);
        continue;
      } finally {
        loadingSideQuotes.delete(session.id);
      }
      if (!alive) return;
      const current = sideQuotes();
      const next = mergeLoadedSideQuotes(current, session.id, loaded);
      if (next !== current) sideQuotes.set(next);
    }
  };
  // A side question about several replies forks through the latest of them.
  const latestOf = (positions: readonly HistoryRowAddress[]) => {
    const at = (position: HistoryRowAddress) =>
      rows().findIndex((row) => row.position && sameHistoryRow(row.position, position));
    return positions.reduce((best, next) => (at(best) >= at(next) ? best : next));
  };
  const positionOfTurn = (turnId: string): HistoryRowAddress | null =>
    positionOfTurnAt(rows(), turnId, runTurn());
  const turnHasPosition = (turnId: string, anchor: HistoryRowAddress, turnKey?: string): boolean =>
    turnHasPositionAt(historyRows().byTurn, turnId, anchor, turnKey);
  const isRunningQuote = (quote: QuoteRef): boolean =>
    isRunningQuoteAt(quote, sessionId, rows(), runTurn());
  const hasRunningDraftQuote = () => quotes().some(isRunningQuote);
  const positionOfQuote = (quote: QuoteRef): HistoryRowAddress | null =>
    positionOfQuoteAt(quote, sessionId, rows(), runTurn());
  const buildBakaQuote = (
    turnId: string,
    message: BakaTranscriptMessage,
    text: string,
  ): QuoteRef => {
    const ref = quoteBakaMessage(
      message,
      sessionId,
      message.discovery ? tr('Proactive discovery') : (displayTitle() ?? tr('New conversation')),
      text,
      Date.now(),
    );
    return ref.sourceTurnId ? ref : { ...ref, sourceTurnId: turnId };
  };
  // Side questions copy the selected/draft quotes without clearing the main draft,
  // so edits made while the side card is open or a cancelled card never lose user notes.
  const askAbout = (
    position: HistoryRowAddress,
    sidePassages: readonly QuoteRef[],
    anchorTop?: number,
  ) =>
    props.askBeside!({
      quotes: sidePassages,
      ...(anchorTop !== undefined ? { anchorTop } : {}),
      ask: async (question) => {
        const observed = await host.query('agent', 'observe', { sessionId });
        const forked = await props.control('fork', {
          sessionId,
          expectedRevision: observed.session.revision,
          position: { kind: 'through_source_turn', position },
          title: sideTitle(question),
          labels: [],
          side: true,
        });
        if (forked.kind !== 'forked') throw forkRejectionError(forked);
        sideQuotes.set(
          new Map(sideQuotes()).set(
            forked.session.id,
            sidePassages
              .filter((quote) => quoteFromSession(quote, sessionId))
              .map((quote) => ({
                text: quote.text,
                ...(quote.sourceTurnId ? { turnId: quote.sourceTurnId } : {}),
                ...(quote.sourceMessageId ? { messageId: quote.sourceMessageId } : {}),
              })),
          ),
        );
        sideQuestions.set([
          forked.session,
          ...sideQuestions().filter((session) => session.id !== forked.session.id),
        ]);
        return forked.session.id as string;
      },
      discard: async (id) => {
        const observed = await host.query('agent', 'observe', { sessionId: id });
        await props.control('changeSession', {
          sessionId: id,
          expectedRevision: observed.session.revision,
          action: 'remove',
        });
        if (alive) sideQuestions.set(sideQuestions().filter((session) => session.id !== id));
      },
    });
  const sideActions =
    props.askBeside && !props.side
      ? {
          canAsk: (row: Row) =>
            !!row.position && row.turnId !== runTurn() && !hasRunningDraftQuote(),
          canAskBaka: (turnId: string) =>
            turnId !== runTurn() && !hasRunningDraftQuote() && positionOfTurn(turnId) !== null,
          ask: (row: Row, passage: string | null, anchorTop?: number) => {
            if (!row.position || row.turnId === runTurn()) return false;
            const currentQuotes = quotes();
            if (currentQuotes.some(isRunningQuote)) return false;
            let combined = currentQuotes;
            if (passage && passage.trim()) {
              const here: QuoteRef = {
                text: passage,
                ...(row.messageId ? { sourceMessageId: row.messageId } : {}),
                ...(row.turnId ? { sourceTurnId: row.turnId } : {}),
              };
              const merged = upsertDraftQuote(currentQuotes, here, []);
              if (!merged) {
                notice.set(tr('Too many quotes'));
                return false;
              }
              combined = merged.quotes;
            }
            const positions = [
              row.position,
              ...combined
                .map(positionOfQuote)
                .filter((pos): pos is HistoryRowAddress => pos !== null),
            ];
            askAbout(latestOf(positions), combined, anchorTop);
            return true;
          },
          askBaka: (
            turnId: string,
            message: BakaTranscriptMessage,
            passage: string | null,
            anchorTop?: number,
          ) => {
            if (turnId === runTurn()) return false;
            const position = positionOfTurn(turnId);
            if (!position) return false;
            const currentQuotes = quotes();
            if (currentQuotes.some(isRunningQuote)) return false;
            let combined = currentQuotes;
            if (passage && passage.trim()) {
              const here = buildBakaQuote(turnId, message, passage);
              const merged = upsertDraftQuote(currentQuotes, here, []);
              if (!merged) {
                notice.set(tr('Too many quotes'));
                return false;
              }
              combined = merged.quotes;
            }
            const positions = [
              position,
              ...combined
                .map(positionOfQuote)
                .filter((pos): pos is HistoryRowAddress => pos !== null),
            ];
            askAbout(latestOf(positions), combined, anchorTop);
            return true;
          },
          asked: (position: HistoryRowAddress) => sideQuestionsAt(sideQuestions(), position),
          askedForTurn: (turnId: string) =>
            sideQuestions()
              .filter((item) => {
                const anchor = sideAnchor(item);
                return anchor !== null && turnHasPosition(turnId, anchor);
              })
              .reverse(),
          // A side question marks the reply it was asked beside, and each
          // other reply a passage of it was gathered from.
          marks: (row: Row) =>
            sideQuestions()
              .toReversed()
              .flatMap((item) => {
                const itemQuotes = sideQuotes().get(item.id) ?? [];
                const anchor = sideAnchor(item);
                const beside =
                  anchor !== null && !!row.position && sameHistoryRow(anchor, row.position);
                const inAnchoredTurn =
                  beside ||
                  (anchor !== null &&
                    !!row.turnId &&
                    sideQuotesNeedAnchoredTurn(itemQuotes) &&
                    turnHasPosition(row.turnId, anchor, historyTurnKey(row)));
                const quotes = sideQuotesForRow(itemQuotes, row, inAnchoredTurn);
                return beside || quotes.length > 0 ? [{ item, quotes }] : [];
              }),
          marksForBakaMessage: (turnId: string, messageId: string) =>
            sideQuestions()
              .toReversed()
              .flatMap((item) => {
                const anchor = sideAnchor(item);
                const beside = anchor !== null && turnHasPosition(turnId, anchor);
                const quotes = sideQuotesForRow(
                  sideQuotes().get(item.id) ?? [],
                  { turnId, messageId },
                  beside,
                );
                return beside || quotes.length > 0 ? [{ item, quotes }] : [];
              }),
          open: (id: string) => {
            props.openSideQuestion?.(id);
          },
          shown: () => props.sideQuestionId?.() ?? null,
        }
      : undefined;
  if (sideActions) {
    // What a side question is doing follows the catalog, also with its card
    // closed: one that works, waits for the user or has an unread reply says so.
    const listed = createScopedCatalog(host, () => ({ kind: 'side_questions', sessionId }));
    effect(() => {
      const sessions = [...listed()];
      sideQuestions.set(sessions);
      void loadSideQuotes(sessions);
    });
  }
  const canOpenWorker = () => !!(props.openSessionBeside ?? props.openSessionHere);
  const openWorker = (id: string) => (props.openSessionBeside ?? props.openSessionHere)?.(id);
  const openFamilySession = (id: string) =>
    (props.openSessionHere ?? props.openSessionBeside)?.(id);
  const familyAction = signal<{
    session: SessionActionTarget;
    action: SessionMenuAction;
  } | null>(null);
  effect(() => {
    if (!props.visible() && untracked(familyAction) !== null) familyAction.set(null);
  });
  const familyActionsDisabled = () =>
    props.connectionLost() || Boolean(props.sessionActionBusy?.());
  const canOpenFamilyBeside = (target: Pick<AgentSession, 'id'>) =>
    Boolean(
      props.openBeside &&
        target.id !== sessionId &&
        !props.besideSessionIds?.().includes(target.id),
    );
  const handleFamilyAction = (target: SessionActionTarget, action: SessionMenuAction) => {
    if (action === 'open_beside') {
      if (canOpenFamilyBeside(target)) props.openBeside?.(target.id);
      return;
    }
    if (!props.changeSession) return;
    if (isDirectSessionAction(action)) {
      void props.changeSession({ kind: action, session: target }).catch((reason) => {
        if (!alive) return;
        toast.show({
          id: 'workbench.session-action-error',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not update the conversation.')),
        });
      });
      return;
    }
    familyAction.set({ session: target, action });
  };
  const familyChildrenOpen = signal(false);
  const familySiblingsOpen = signal(false);
  const isBakaHeader = computed(
    () =>
      baka.identity() === 'baka' &&
      Boolean(props.restartBaka) &&
      props.bakaSession?.() === sessionId,
  );
  const capsuleInset = () => (isBakaHeader() && bakaMain() ? (props.bakaCapsuleInset ?? 0) : 0);
  const floatingBaka = () => capsuleInset() > 0;
  const historyInset = () => (reading() === 'chat' ? capsuleInset() : 0);
  const historyViewport = (frame: { pagePosition: Point; bounds: Bounds }) => ({
    top: frame.pagePosition.y + historyInset(),
    height: frame.bounds.size.height - historyInset(),
  });
  const familyActiveChildren = createScopedCatalog(
    host,
    () =>
      props.compact || isBakaHeader() || platform.idiom === 'terminal'
        ? null
        : { kind: 'children', sessionId },
    { filter: 'active' },
  );
  const familyChildren = createScopedCatalog(host, () =>
    !props.compact && !isBakaHeader() && platform.idiom !== 'terminal' && familyChildrenOpen()
      ? { kind: 'children', sessionId }
      : null,
  );
  const familySiblings = createScopedCatalog(host, () =>
    !props.compact && parentSessionId() && familySiblingsOpen()
      ? { kind: 'children', sessionId: parentSessionId()! }
      : null,
  );
  let siblingStepToken = 0;
  const stepSibling = (step: -1 | 1) => {
    const pid = parentSessionId();
    if (props.compact || !pid) return;
    if (familySiblingsOpen() && familySiblings.ready()) {
      const target = siblingTarget(familySiblings(), sessionId, step);
      if (target) openFamilySession(target.id);
      return;
    }
    const token = ++siblingStepToken;
    void loadScopedCatalog(host, { kind: 'children', sessionId: pid })
      .then((all) => {
        if (!alive || siblingStepToken !== token || parentSessionId() !== pid) return;
        const target = siblingTarget(all, sessionId, step);
        if (target) openFamilySession(target.id);
      })
      .catch(() => {});
  };
  const familyParent = signal<FamilyParent | null>(null);
  const setFamilyParent = (next: FamilyParent | null) => {
    const prev = untracked(familyParent);
    if (
      prev === next ||
      (prev &&
        next &&
        prev.id === next.id &&
        prev.title === next.title &&
        prev.workspacePath === next.workspacePath &&
        prev.hasGrandparent === next.hasGrandparent &&
        prev.rootId === next.rootId)
    ) {
      return;
    }
    familyParent.set(next);
  };
  const hasFamilyParent = computed(() => platform.idiom !== 'terminal' && familyParent() !== null);
  effect(() => {
    const pid = parentSessionId();
    if (props.compact || !pid) {
      setFamilyParent(null);
      return;
    }
    let cancelled = false;
    // Read cached sidebar metadata without subscribing to the entire catalog stream,
    // otherwise every active session update re-runs this effect and re-queries observe.
    const known = untracked(() => props.knownSession?.(pid));
    if (known) {
      const knownAncestors = known.ancestorIds ?? [];
      const knownRoot = knownAncestors.at(-1) ?? (known.parentSessionId === null ? known.id : null);
      setFamilyParent({
        id: known.id,
        title: known.title,
        workspacePath: known.workspace.path,
        hasGrandparent: known.parentSessionId !== null,
        rootId: knownRoot,
      });
      if (knownRoot !== null) return;
    }
    void (async () => {
      try {
        const page = await host.query('agent', 'sessionMetadata', { sessionIds: [pid] });
        if (!alive || cancelled) return;
        const meta = page.sessions[0];
        if (!meta) return;
        const ancestors = meta.ancestorIds ?? [];
        const rootId = ancestors.at(-1) ?? (meta.parentSessionId === null ? meta.id : null);
        setFamilyParent({
          id: meta.id,
          title: meta.title,
          workspacePath: meta.workspacePath ?? '',
          hasGrandparent: meta.parentSessionId !== null,
          rootId,
        });
      } catch {
        // Parent may be archived or unavailable; keep any cached label.
      }
    })();
    cleanup(() => {
      cancelled = true;
    });
  });
  const openLink: ConversationProps['openLink'] = async (target, restoreFocus) => {
    const id = sessionIdFromLink(target);
    if (id !== undefined) openWorker(id);
    else await props.openLink(target, restoreFocus);
  };
  const senders = createMessageSenders(
    host,
    senderIds,
    (id) => props.knownSession?.(id),
    () => (canOpenWorker() ? openWorker : undefined),
    props.rootName,
  );
  const workFold = (turn: TurnPresentation) => turnWorkFold(turn, platform.idiom === 'terminal');
  const turnExpanded = (turn: TurnPresentation) => {
    const fold = workFold(turn);
    return fold === 'unavailable' || (turnState(turn.turnKey).expanded() ?? fold === 'open');
  };
  // Showing something in a folded turn opens it; an open turn keeps folding by default.
  const unfoldTurn = (turn: TurnPresentation) => {
    if (!turnExpanded(turn)) turnState(turn.turnKey).expanded.set(true);
  };
  const trajectoryRequests = createTrajectoryRequests({
    active: () => reading() === 'trajectory' && props.visible(),
    rows,
    through: () => historyWindow()?.through,
    read: (through, position, after) =>
      host.query('agent', 'historyRequests', {
        sessionId,
        through,
        position,
        after,
      }),
    failed: (reason) => report(reason),
  });
  const trajectoryData = computed(() => {
    if (reading() !== 'trajectory') return null;
    const projected = projection();
    return {
      entries: projectTrajectory(projected, trajectoryRequests()),
      rowsById: projected.rowsById,
      toolTiming: projected.toolTiming,
    };
  });
  const trajectory = computed(() => trajectoryData()?.entries ?? []);
  const trajectoryByKey = computed(() => new Map(trajectory().map((entry) => [entry.key, entry])));
  const trajectoryOverview = computed(() => {
    const data = trajectoryData();
    const mode = trajectoryDurationMode() ? 'duration' : 'sequence';
    return data
      ? trajectoryTimeline(data.entries, data.rowsById, mode, data.toolTiming)
      : trajectoryTimeline([], undefined, mode);
  });
  const trajectoryResolvedRange = computed(() =>
    trajectorySelectionRange(trajectoryOverview(), trajectoryRange()),
  );
  const trajectoryRangeKeys = computed(() =>
    trajectoryTimelineKeysInRange(trajectoryOverview(), trajectoryResolvedRange()),
  );
  const trajectoryRangeTurns = computed(() =>
    trajectoryTimelineTurnsInRange(trajectoryOverview(), trajectoryResolvedRange()),
  );
  const sameKeySet = (left: ReadonlySet<string> | null, right: ReadonlySet<string> | null) =>
    left === right ||
    (left !== null &&
      right !== null &&
      left.size === right.size &&
      [...left].every((key) => right.has(key)));
  const trajectoryDurableSearch = computed<{
    query: string;
    keys: ReadonlySet<string>;
  } | null>(() => {
    const query = trajectoryQuery().trim().toLocaleLowerCase();
    if (!query || reading() !== 'trajectory') return null;
    const durable = historyRows().byId;
    const pendingById = new Map(shownPending().map((row) => [stableRowId(row), row]));
    const keys = new Set<string>();
    for (const entry of trajectory()) {
      if (entry.kind === 'trajectory-request') {
        const { modelId, finished } = entry.request;
        if (
          modelId.toLocaleLowerCase().includes(query) ||
          (finished?.diagnostic?.toLocaleLowerCase().includes(query) ?? false)
        ) {
          keys.add(entry.key);
        }
      } else if (entry.kind === 'trajectory-record') {
        const row = durable.get(entry.rowId) ?? pendingById.get(entry.rowId);
        if (row && trajectoryRecordMatches(row, query, trajectoryLabel(row, plugins))) {
          keys.add(entry.key);
        }
      }
    }
    return { query, keys };
  });
  const trajectoryLiveSearchKeys = computed<ReadonlySet<string>>(
    () => {
      const base = trajectoryDurableSearch();
      if (!base) return new Set();
      const durable = historyRows().byId;
      const liveById = liveRows().byId;
      if (liveById.size === 0) return new Set();
      const byKey = trajectoryByKey();
      const matched = new Set<string>();
      for (const [rowId, row] of liveById) {
        if (durable.has(rowId)) continue;
        const entryKey = trajectoryRecordKey(rowId);
        if (!byKey.has(entryKey)) continue;
        if (trajectoryRecordMatches(row, base.query, trajectoryLabel(row, plugins))) {
          matched.add(entryKey);
        }
      }
      return matched;
    },
    { equals: sameKeySet },
  );
  const trajectorySearchKeys = computed<ReadonlySet<string> | null>(
    () => {
      const base = trajectoryDurableSearch();
      if (!base) return null;
      const liveKeys = trajectoryLiveSearchKeys();
      if (liveKeys.size === 0) return base.keys;
      return new Set([...base.keys, ...liveKeys]);
    },
    { equals: sameKeySet },
  );
  const trajectoryTurns = computed(() =>
    trajectory().flatMap((entry) => (entry.kind === 'trajectory-turn' ? [entry.turnKey] : [])),
  );
  const trajectoryParents = computed(
    () =>
      new Set(
        trajectory().flatMap((entry) =>
          entry.kind === 'trajectory-record' ? entry.ancestorToolKeys : [],
        ),
      ),
  );
  const allTrajectorySubcallsCollapsed = computed(
    () =>
      trajectoryParents().size > 0 &&
      [...trajectoryParents()].every((key) => trajectoryCollapsedTools().has(key)),
  );
  const toggleTrajectoryTool = (key: string) => {
    const next = new Set(trajectoryCollapsedTools());
    if (!next.delete(key)) next.add(key);
    trajectoryCollapsedTools.set(next);
  };
  const allTrajectoryTurnsCollapsed = computed(
    () =>
      trajectoryTurns().length > 0 &&
      trajectoryTurns().every((key) => trajectoryCollapsed().has(key)),
  );
  const toggleTrajectoryTurn = (key: string) => {
    const next = new Set(trajectoryCollapsed());
    if (!next.delete(key)) next.add(key);
    trajectoryCollapsed.set(next);
  };
  const selectedTrajectory = computed(() => {
    if (reading() !== 'trajectory') return null;
    const key = trajectorySelection();
    const entry = key === null ? undefined : trajectoryByKey().get(key);
    return entry && entry.kind !== 'trajectory-turn' ? entry : null;
  });
  type DisplayEntry =
    | TrajectoryEntry
    | { kind: 'summary'; key: string; turnKey: string }
    | {
        kind: 'quietSummary';
        key: string;
        turnKeys: readonly string[];
        followedByBakaTurnId?: string;
        activePlaceholder?: boolean;
      }
    | {
        kind: 'quietTurn';
        key: string;
        groupKey: string;
        turnKey: string;
        index: number;
        total: number;
        replied: boolean;
      }
    | { kind: 'sources'; key: string; sources: AnswerSource[]; citationRowIds?: string[] }
    | { kind: 'process'; key: string; group: ProcessGroup; nested?: boolean }
    | {
        kind: 'row';
        key: string;
        rowId: string;
        turnKey?: string;
        work?: boolean;
        nested?: boolean;
        repeats?: number;
        citations?: InlineCitation[];
        sources?: AnswerSource[];
        citationRowIds?: string[];
      }
    | { kind: 'baka'; key: string; turnId: string }
    | { kind: 'bakaNote'; key: string; turnId: string }
    | { kind: 'call'; key: string; call: VoiceCall }
    | { kind: 'bakaWorking'; key: string };
  const chatSections = new WeakMap<
    ProcessProjection,
    {
      entries: DisplayEntry[];
      turns: [TurnPresentation, boolean][];
    }
  >();
  // A retry or a child run keeps the run at work; an approval has its own card.
  // An accepted pending send bridges the gap until the run is admitted.
  const atWork = () => {
    const running = runTurn();
    if (running !== null && chatTurnVisibility(historyRows().byTurn.get(running)) !== 'visible')
      return false;
    return workingRowActive({
      run: run(),
      quietWait: quietWaits(execution()).length > 0,
      waitingForUser: interactions().entries.length > 0,
      pendingCount: pendingMessages().length,
      outgoingCount: outgoing().length,
    });
  };
  const chatDisplaySections = computed(() =>
    projectionSections().map((section) => {
      const cache = chatSections.get(section);
      if (cache && cache.turns.every(([turn, open]) => turnExpanded(turn) === open))
        return cache.entries;
      const entries = chatEntries(section, false);
      chatSections.set(section, {
        entries,
        turns: [...section.turns.values()].map((turn) => [turn, turnExpanded(turn)]),
      });
      return entries;
    }),
  );
  const latestAnswerSources = computed<readonly AnswerSource[]>(() => {
    if (!atHistoryTail() || bakaView() !== 'ordinary') return [];
    const sections = chatDisplaySections();
    for (let index = sections.length - 1; index >= 0; index--) {
      const entries = sections[index]!;
      for (let at = entries.length - 1; at >= 0; at--) {
        const item = entries[at]!;
        if (item.kind === 'sources') return item.sources;
        if (item.kind === 'row') {
          if (item.sources) return item.sources;
          const role = currentRow(item.rowId)?.role;
          if (role === 'assistant' || role === 'user') return [];
        }
      }
    }
    return [];
  });
  // Dedicated memo so switching to Trajectory does not overwrite Baka Chat's previous
  // quietSummary keys and collapse expanded quiet groups on return.
  const bakaChatDisplay = computed<DisplayEntry[]>((previous) =>
    bakaView() !== 'ordinary' ? chatEntries(projection(), true, previous) : [],
  );
  const otherDisplay = computed<DisplayEntry[]>(() => {
    if (reading() === 'trajectory') {
      const searchKeys = trajectorySearchKeys();
      return visibleTrajectory(
        trajectory(),
        trajectoryCollapsed(),
        trajectoryCollapsedTools(),
        searchKeys !== null ? (entry) => searchKeys.has(entry.key) : undefined,
      );
    }
    const chat = bakaChatDisplay();
    const calls = baka.calls();
    if (!calls.length) return chat;
    const entries: DisplayEntry[] = [];
    let next = 0;
    const insert = (call: VoiceCall) =>
      entries.push({ kind: 'call', key: 'call/' + call.callId, call });
    for (const entry of chat) {
      const at = entryAccess.time(entry);
      if (at !== undefined) {
        while (next < calls.length && calls[next]!.startedAt <= at) insert(calls[next++]!);
      }
      entries.push(entry);
    }
    while (next < calls.length) insert(calls[next++]!);
    return entries;
  });
  const ordinaryChat = () => reading() === 'chat' && bakaView() === 'ordinary';
  // A model can take minutes to say its first word, or wait to retry. Until the
  // running Turn has its own header, ordinary Chat says it is at work, as Baka
  // Chat does. The row stays outside the cached sections, which do not follow
  // the run.
  const workingEntries: DisplayEntry[] = [{ kind: 'bakaWorking', key: 'baka/working' }];
  const ordinaryChatSections = computed(() => {
    const sections = chatDisplaySections();
    // A message on its way out is answered by the same row a run at work shows.
    if (!atWork()) return sections;
    const running = runTurn();
    const headed =
      running !== null &&
      sections.some((entries) =>
        entries.some(
          (item) =>
            (item.kind === 'process' && item.group.turnKey === running) ||
            (item.kind === 'summary' && item.turnKey === running),
        ),
      );
    return headed ? sections : [...sections, workingEntries];
  });
  const display = () => (ordinaryChat() ? ordinaryChatSections().flat() : otherDisplay());
  const hasInlineRecoveryIndicator = computed(() => {
    const running = runTurn();
    const entries = display();
    const tool = latestToolActivity(toolActivity(), runId(), running);
    return entries.some((item) => {
      if (item.kind === 'bakaWorking') {
        return (
          (run() === 'waiting' && retrying(quietWaits(execution()))) ||
          (props.compact && !ordinaryChat()) ||
          !tool
        );
      }
      if (item.kind === 'summary' && running !== null && item.turnKey === running) {
        return activity().kind !== 'waiting_for_user';
      }
      if (
        item.kind === 'quietSummary' &&
        ((running !== null && item.turnKeys.includes(running)) || item.activePlaceholder)
      ) {
        return activity().kind !== 'waiting_for_user';
      }
      return false;
    });
  });
  function chatEntries(
    section: ProcessProjection,
    bakaChat: boolean,
    previousEntries?: readonly DisplayEntry[],
  ): DisplayEntry[] {
    const showWork = !(bakaChat && props.compact);
    const result: DisplayEntry[] = [];
    const summaries = new Set<string>();
    const hiddenRoomTurns = roomOnlyTurns(section.rowsById.values());
    const bakaActivity = bakaChat ? bakaTurnActivity(section.rowsById.values()) : undefined;
    const bakaTurnStarts = bakaChat
      ? bakaTurnStartTimestamps(section.rowsById.values())
      : undefined;
    const turnStartTimestamp = (turnId: string, turn: TurnPresentation): number | null => {
      const started = typeof turn.timing?.startedAt === 'number' ? turn.timing.startedAt : null;
      const rowStart = bakaTurnStarts?.get(turnId) ?? null;
      if (started !== null && rowStart !== null) return Math.min(started, rowStart);
      return started ?? rowStart;
    };
    const unanswered = (turnId: string, sent: boolean) => {
      const turn = section.turns.get(turnId);
      return (
        turn &&
        !hiddenRoomTurns.has(turnId) &&
        baka.coversBefore(turnStartTimestamp(turnId, turn)) &&
        bakaTurnEnding({
          finished: !turn.active && turnId !== runTurn(),
          outcome: turnOutcome(turn),
          sent,
          activity: bakaActivity?.get(turnId),
        }) === 'unanswered'
      );
    };
    if (bakaChat && showWork) {
      type MutableSlice = {
        turnKey: string;
        leadingVisible: DisplayEntry[];
        hasSummary: boolean;
        foldable: boolean;
        running: boolean;
        bodyEntries: BakaTurnBodyItem<DisplayEntry, DisplayEntry>[];
        trailingVisible: DisplayEntry[];
        hasBakaReply: boolean;
      };
      const slices: MutableSlice[] = [];
      const runningTurn = runTurn();
      let current: MutableSlice | undefined;
      let anonIndex = 0;

      const finishCurrent = () => {
        if (!current) return;
        const turnId = current.turnKey;
        const sent = baka.forTurn(turnId).length > 0;
        if (sent) {
          current.hasBakaReply = true;
          current.trailingVisible.push({
            kind: 'baka',
            key: `baka/${turnId}`,
            turnId,
          });
        }
        if (unanswered(turnId, sent)) {
          current.trailingVisible.push({
            kind: 'bakaNote',
            key: `baka/${turnId}/note`,
            turnId,
          });
        }
        slices.push(current);
        current = undefined;
      };

      for (const entry of section.entries) {
        const row = entry.kind === 'message' ? section.rowsById.get(entry.rowId) : undefined;
        const turnId =
          entry.kind === 'process'
            ? entry.turnKey
            : row === undefined
              ? undefined
              : historyTurnKey(row);
        const turn = turnId ? section.turns.get(turnId) : undefined;
        if (
          turnId !== undefined &&
          hiddenRoomTurns.has(turnId) &&
          row?.role !== 'compaction' &&
          baka.forTurn(turnId).length === 0
        )
          continue;

        if (turnId === undefined) {
          if (entry.kind === 'message' && row && !bakaChatHidesRow(row)) {
            finishCurrent();
            slices.push({
              turnKey: `anon/${anonIndex++}`,
              leadingVisible: [
                { kind: 'row', key: entry.key, rowId: entry.rowId, repeats: entry.repeats },
              ],
              hasSummary: false,
              foldable: false,
              running: false,
              bodyEntries: [],
              trailingVisible: [],
              hasBakaReply: false,
            });
          }
          continue;
        }

        if (current?.turnKey !== turnId) {
          finishCurrent();
          const fold = turn ? workFold(turn) : 'unavailable';
          current = {
            turnKey: turnId,
            leadingVisible: [],
            hasSummary: false,
            foldable: fold !== 'unavailable',
            running: turn ? turn.active && turnOutcome(turn) === null : turnId === runningTurn,
            bodyEntries: [],
            trailingVisible: [],
            hasBakaReply: false,
          };
        }

        const outcome = turn && turnOutcome(turn);
        const foldedWork = turn && workFold(turn) === 'closed';
        if (
          turn &&
          (entry.kind === 'process' ||
            (row?.role === 'compaction' && turn.foldedWork) ||
            row?.role === 'assistant' ||
            (row?.role === 'failure' && (outcome === 'completed' || foldedWork))) &&
          showTurnSummary(turn, platform.idiom === 'terminal')
        ) {
          current.hasSummary = true;
        }

        if (entry.kind === 'process') {
          current.bodyEntries.push({
            kind: 'work',
            item: { kind: 'process', key: entry.key, group: entry },
          });
        } else if (row) {
          if (bakaChatHidesRow(row)) continue;
          const rowEntry: DisplayEntry = {
            kind: 'row',
            key: entry.key,
            rowId: entry.rowId,
            turnKey: turnId,
            repeats: entry.repeats,
          };
          if (entry.processTurnKey && turn && !turn.answerOutputIds.includes(entry.rowId)) {
            current.bodyEntries.push({
              kind: current.foldable ? 'work' : 'visible',
              item: rowEntry,
            });
            continue;
          }
          if (row.role === 'failure' && turn) {
            current.bodyEntries.push({
              kind: current.foldable ? 'work' : 'visible',
              item: rowEntry,
            });
            continue;
          }
          if (!current.hasSummary && current.bodyEntries.length === 0) {
            current.leadingVisible.push(rowEntry);
          } else {
            current.bodyEntries.push({ kind: 'visible', item: rowEntry });
          }
        }
      }
      finishCurrent();

      const headed =
        runningTurn !== null &&
        slices.some(
          (slice) =>
            slice.turnKey === runningTurn &&
            (slice.hasSummary || slice.bodyEntries.some((item) => item.kind === 'work')),
        );
      let previousQuietGroupKeys: Set<string> | undefined;
      if (previousEntries) {
        for (const entry of previousEntries) {
          if (entry.kind === 'quietSummary') {
            previousQuietGroupKeys ??= new Set();
            previousQuietGroupKeys.add(entry.key);
          }
        }
      }
      const grouped = groupBakaChatTurns<DisplayEntry, DisplayEntry>({
        turns: slices as BakaQuietTurnSlice<DisplayEntry, DisplayEntry>[],
        trailingWorkingPlaceholder: atWork() && !headed,
        isGroupExpanded: (groupKey) => quietGroupState(groupKey)(),
        isSingleTurnExpanded: (turnKey) => {
          const turn = section.turns.get(turnKey);
          return turn ? turnExpanded(turn) : false;
        },
        isSubTurnExpanded: (turnKey) => turnState(turnKey).expanded() === true,
        previousQuietGroupKeys,
      });

      for (const item of grouped) {
        switch (item.kind) {
          case 'visible':
            result.push(item.item);
            break;
          case 'work':
            if (item.item.kind === 'process') {
              result.push(item.nested ? { ...item.item, nested: true } : item.item);
            } else if (item.item.kind === 'row') {
              result.push({
                ...item.item,
                work: true,
                ...(item.nested ? { nested: true } : {}),
              });
            } else {
              result.push(item.item);
            }
            break;
          case 'summary':
          case 'quietSummary':
          case 'quietTurn':
          case 'bakaWorking':
            result.push(item);
            break;
        }
      }
      return result;
    }
    // Until the Host has said whether this is the Baka, assume it is: showing the model's
    // own text on the Baka's Chat would publish internal output, while a short blank on an
    // ordinary conversation only delays it. Reading a Baka never becomes visible by failing.
    // The Baka's reply to a Turn is what it sent with SendUser during that Turn,
    // shown after the Turn's own entries.
    let openTurn: string | undefined;
    let workingShown = false;
    // Chat hides the model's own output. Until the running Turn has its own header,
    // show that the Baka is at work, where that header will appear so it replaces
    // this row in place instead of arriving above an already shown reply.
    const working = (turnId: string | undefined) => {
      const running = runTurn();
      if (!atWork() || workingShown || (turnId !== undefined && turnId !== running)) return;
      const headed = result.some(
        (item) =>
          running !== null &&
          ((item.kind === 'process' && item.group.turnKey === running) ||
            (item.kind === 'summary' && item.turnKey === running)),
      );
      if (headed) return;
      workingShown = true;
      result.push({ kind: 'bakaWorking', key: 'baka/working' });
    };
    const speak = () => {
      if (openTurn !== undefined) {
        working(openTurn);
        const sent = baka.forTurn(openTurn).length > 0;
        if (sent) {
          result.push({
            kind: 'baka',
            key: `baka/${openTurn}`,
            turnId: openTurn,
          });
        }
        if (unanswered(openTurn, sent))
          result.push({
            kind: 'bakaNote',
            key: `baka/${openTurn}/note`,
            turnId: openTurn,
          });
      }
      openTurn = undefined;
    };
    let sources: Map<string, AnswerSource> | undefined;
    let citationRowIds: string[] | undefined;
    let anchors: Map<string, InlineCitation[]> | undefined;
    let citationTurn: string | undefined;
    let turnStart = 0;
    const partKey = (row: ProcessRow, ordinal: number) =>
      JSON.stringify([row.runId, row.modelPart!.stepId, row.modelPart!.attemptId, ordinal]);
    const flushSources = () => {
      if (sources?.size) {
        const list = [...sources.values()];
        let answer: Extract<DisplayEntry, { kind: 'row' }> | undefined;
        for (let index = turnStart; index < result.length; index++) {
          const item = result[index]!;
          if (item.kind !== 'row') continue;
          const row = section.rowsById.get(item.rowId);
          if (row?.role !== 'assistant' || row.field !== 'body') continue;
          answer = item;
          if (anchors && row.modelPart)
            item.citations = anchors.get(partKey(row, row.modelPart.ordinal));
        }
        if (answer && platform.idiom !== 'terminal') {
          answer.sources = list;
          answer.citationRowIds = citationRowIds;
        } else {
          result.push({
            kind: 'sources',
            key: 'sources/' + (citationTurn ?? result[turnStart]?.key ?? list[0]!.key),
            sources: list,
            citationRowIds,
          });
        }
      }
      sources = undefined;
      citationRowIds = undefined;
      anchors = undefined;
      turnStart = result.length;
    };
    for (const entry of section.entries) {
      const row = entry.kind === 'message' ? section.rowsById.get(entry.rowId) : undefined;
      const turnId =
        entry.kind === 'process'
          ? entry.turnKey
          : row === undefined
            ? undefined
            : historyTurnKey(row);
      const turn = turnId ? section.turns.get(turnId) : undefined;
      if (!bakaChat && turnId !== citationTurn) {
        flushSources();
        citationTurn = turnId;
      }
      if (
        turnId !== undefined &&
        hiddenRoomTurns.has(turnId) &&
        row?.role !== 'compaction' &&
        (!bakaChat || baka.forTurn(turnId).length === 0)
      )
        continue;
      if (bakaChat && turnId !== openTurn) {
        speak();
        openTurn = turnId;
      }
      const outcome = turn && turnOutcome(turn);
      const foldedWork = turn && workFold(turn) === 'closed';
      if (
        showWork &&
        turn &&
        (entry.kind === 'process' ||
          (row?.role === 'compaction' && turn.foldedWork) ||
          row?.role === 'assistant' ||
          // Recovered failures sit under the summary that folds them.
          (row?.role === 'failure' && (outcome === 'completed' || foldedWork))) &&
        !summaries.has(turn.turnKey) &&
        showTurnSummary(turn, platform.idiom === 'terminal')
      ) {
        summaries.add(turn.turnKey);
        result.push({
          kind: 'summary',
          key: `turn/${turn.turnKey}`,
          turnKey: turn.turnKey,
        });
      }
      if (entry.kind === 'process') {
        if (!showWork || !turn || !turnExpanded(turn)) continue;
        result.push({ kind: 'process', key: entry.key, group: entry });
      } else if (row) {
        // Only SendUser publishes for the Baka. Model output and host-authored
        // user messages stay internal in Trajectory; failures remain visible.
        if (bakaChat && bakaChatHidesRow(row)) continue;
        if (
          entry.processTurnKey &&
          turn &&
          !turnExpanded(turn) &&
          !turn.answerOutputIds.includes(entry.rowId)
        )
          continue;
        // A completed turn recovered from its failures (retries that later
        // succeeded); they fold away with the rest of its work.
        if (row.role === 'failure' && turn && !turnExpanded(turn)) continue;
        if (row.sourceCitation) {
          const source = answerSource(row, entry.rowId);
          if (source) {
            citationRowIds ??= [];
            citationRowIds.push(entry.rowId);
            sources ??= new Map();
            if (!sources.has(source.key)) sources.set(source.key, source);
            if (row.modelPart && row.citationAnchor && row.citation) {
              anchors ??= new Map();
              const key = partKey(row, row.citationAnchor.part);
              const atPart = anchors.get(key) ?? [];
              atPart.push({ source, anchor: row.citationAnchor });
              anchors.set(key, atPart);
            }
          }
          continue;
        }
        result.push({
          kind: 'row',
          key: entry.key,
          rowId: entry.rowId,
          turnKey: turnId,
          repeats: entry.repeats,
        });
      }
    }
    flushSources();
    if (bakaChat) {
      speak();
      // The running Turn may not be projected yet (its message is still pending).
      working(undefined);
    }
    return result;
  }
  const expandedByTurn = new Map<string, boolean>();
  // A turn folds its work by itself once its answer starts. Work the reader opened, or has
  // stopped at, stays.
  const seenRunning = new Set<string>();
  const keepsWorkOpen = (turn: TurnPresentation, work: { key: string }[]) =>
    platform.idiom !== 'terminal' &&
    seenRunning.has(turn.turnKey) &&
    turnState(turn.turnKey).expanded() === null &&
    (work.some((entry) => groupStates.get(entry.key)?.open()) ||
      (historyFollowPaused() && visibleTurns().has(turn.turnKey)));
  effect(() => {
    const activeTurns = new Set<string>();
    for (const section of projectionSections()) {
      for (const turn of section.turns.values()) {
        activeTurns.add(turn.turnKey);
        if (turn.active) seenRunning.add(turn.turnKey);
        const expanded = turnExpanded(turn);
        if (!expanded && expandedByTurn.get(turn.turnKey)) {
          const work = section.entries.filter(
            (entry) => entry.kind === 'process' && entry.turnKey === turn.turnKey,
          );
          if (untracked(() => keepsWorkOpen(turn, work))) {
            unfoldTurn(turn);
            continue;
          }
          for (const entry of work) groupStates.get(entry.key)?.open.set(false);
        }
        expandedByTurn.set(turn.turnKey, expanded);
      }
    }
    for (const key of expandedByTurn.keys()) {
      if (activeTurns.has(key)) continue;
      expandedByTurn.delete(key);
      seenRunning.delete(key);
    }
  });
  // A side question's card shows what was asked in it. What its conversation
  // inherited is read from a snapshot, so those turns have wrapped keys.
  const ownEntries = new WeakMap<DisplayEntry[], DisplayEntry[]>();
  const ownSections = (sections: DisplayEntry[][]) =>
    sections.map((entries) => {
      let own = ownEntries.get(entries);
      if (own) return own;
      const inherited = (entry: DisplayEntry) =>
        (entry.kind === 'summary' || entry.kind === 'row'
          ? entry.turnKey
          : entry.kind === 'process'
            ? entry.group.turnKey
            : undefined
        )?.startsWith('[');
      // An entry with no turn of its own goes with the one before it.
      let kept = !entries.some((entry) => inherited(entry) === true);
      own = entries.filter((entry) => {
        const from = inherited(entry);
        if (from !== undefined) kept = !from;
        return kept;
      });
      if (own.length === entries.length) own = entries;
      ownEntries.set(entries, own);
      return own;
    });
  const displaySections = computed(() =>
    ordinaryChat()
      ? props.side
        ? ownSections(ordinaryChatSections())
        : ordinaryChatSections()
      : [otherDisplay()],
  );
  const entriesByKey = new Map<string, DisplayEntry>();
  const indexedSections = computed((previous: Set<DisplayEntry[]> | undefined) => {
    const current = new Set(displaySections());
    for (const entries of previous ?? []) {
      if (current.has(entries)) continue;
      for (const entry of entries) entriesByKey.delete(entry.key);
    }
    for (const entries of current) {
      if (previous?.has(entries)) continue;
      for (const entry of entries) entriesByKey.set(entry.key, entry);
    }
    return current;
  });
  const displayEntry = (key: string) => {
    indexedSections();
    return entriesByKey.get(key);
  };
  effect(() => {
    const reader = innerReader();
    if (reader !== null && !displayEntry(reader)) innerReader.set(null);
  });
  const keysBySection = new WeakMap<DisplayEntry[], string[]>();
  const keySections = computed(() =>
    displaySections().flatMap((entries) => {
      if (!entries.length) return [];
      let keys = keysBySection.get(entries);
      if (!keys) {
        keys = entries.map((entry) => entry.key);
        keysBySection.set(entries, keys);
      }
      return [keys];
    }),
  );
  type HistoryList = ReadonlyListSource<string> & { sections: string[][]; ends: number[] };
  const historyList = computed<HistoryList>(() => {
    const sections = keySections();
    let length = 0;
    const ends = sections.map((keys) => (length += keys.length));
    return {
      sections,
      ends,
      length,
      at(index) {
        let lo = 0;
        let hi = ends.length;
        while (lo < hi) {
          const mid = (lo + hi) >>> 1;
          if (ends[mid] <= index) lo = mid + 1;
          else hi = mid;
        }
        return sections[lo][index - (ends[lo - 1] ?? 0)];
      },
      spliceFrom(previous) {
        if (!('sections' in previous)) return undefined;
        const old = previous as HistoryList;
        let first = 0;
        let last = sections.length;
        let oldLast = old.sections.length;
        while (first < last && first < oldLast && sections[first] === old.sections[first]) first++;
        while (
          last > first &&
          oldLast > first &&
          sections[last - 1] === old.sections[oldLast - 1]
        ) {
          last--;
          oldLast--;
        }
        let start = ends[first - 1] ?? 0;
        let end = ends[last - 1] ?? 0;
        let oldEnd = old.ends[oldLast - 1] ?? 0;
        // Preserve unchanged keys inside the changed turn too. A tool result
        // can update its call in place without removing its measured row.
        while (start < end && start < oldEnd && this.at(start) === old.at(start)) start++;
        while (end > start && oldEnd > start && this.at(end - 1) === old.at(oldEnd - 1)) {
          end--;
          oldEnd--;
        }
        return [start, oldEnd - start, end - start];
      },
    };
  });
  const lastDisplayKey = () => {
    const list = historyList();
    return list.length ? list.at(list.length - 1) : undefined;
  };
  const displayKeys = () => keySections().flat();
  const activeBodySegmentMemo = createActiveSegmentMemo();
  const collectBodyImageEntries = () => {
    const items: BodyImageMessageInput[] = [];
    const seenMemoKeys = new Set<string>();
    for (const section of displaySections()) {
      for (const entry of section) {
        if (entry.kind === 'baka') {
          const turnRows = historyRows().byTurn.get(entry.turnId) ?? [];
          for (const message of baka.forTurn(entry.turnId)) {
            if (!isVisibleBakaMessage(message, sessionId)) continue;
            const ownerKey = `baka:${entry.turnId}:${message.sequence}`;
            seenMemoKeys.add(ownerKey);
            const markdownSegments = activeBodySegmentMemo.extract(ownerKey, message.text, {
              streaming: false,
              interactiveBlocks: true,
              roomInvites: false,
            });
            const attachments =
              message.attachments && message.attachments.length > 0
                ? message.attachments.map((attachment) => ({
                    key: attachment.id,
                    name: attachment.name,
                    mimeType: attachment.mimeType,
                    kind: attachment.kind,
                    read: {
                      sessionId,
                      offset: 0,
                      source: {
                        kind: 'artifact' as const,
                        id: attachment.id,
                      },
                    },
                  }))
                : undefined;
            if (markdownSegments.length === 0 && (!attachments || attachments.length === 0))
              continue;
            items.push({
              ownerKey,
              sessionId,
              imageSession: (target) => reportedImageSession(turnRows, target) ?? sessionId,
              markdownSegments,
              attachments,
            });
          }
          continue;
        }
        if (entry.kind !== 'row') continue;
        const row = currentRow(entry.rowId);
        if (!row) continue;
        if (
          row.field === 'thinking' ||
          row.role === 'thinking' ||
          row.tool ||
          row.role === 'failure' ||
          row.role === 'compaction' ||
          row.sourceCitation
        )
          continue;
        const ownerKey = `row:${entry.rowId}`;
        let markdownSegments: ReturnType<typeof activeBodySegmentMemo.extract> | undefined;
        let attachmentsFirst = false;
        if (row.role === 'assistant' && row.field === 'body' && hasTextPrefix(row)) {
          seenMemoKeys.add(ownerKey);
          markdownSegments = activeBodySegmentMemo.extract(ownerKey, row.text, {
            streaming: row.closedAt === null || Boolean(row.preview),
            interactiveBlocks: true,
          });
        } else if (isStandardBodyUserRow(row) && hasTextPrefix(row)) {
          const isAgentSender =
            !(row.origin?.kind === 'room' && row.origin.rootId) &&
            senderSession(row.origin) !== null;
          if (isAgentSender) {
            seenMemoKeys.add(ownerKey);
            markdownSegments = activeBodySegmentMemo.extract(ownerKey, row.text, {
              streaming: false,
              interactiveBlocks: true,
            });
          } else {
            attachmentsFirst = true;
            if (userMessagePresentation(row).kind === 'markdown') {
              seenMemoKeys.add(ownerKey);
              markdownSegments = activeBodySegmentMemo.extract(ownerKey, row.text, {
                streaming: false,
                interactiveBlocks: false,
              });
            }
          }
        }
        const attachments =
          row.position &&
          row.attachments &&
          row.attachments.length > 0 &&
          (row.role !== 'user' || isStandardBodyUserRow(row))
            ? row.attachments.map((attachment, index) => ({
                key: index,
                name: attachment.name,
                mimeType: attachment.mimeType,
                kind: attachment.kind,
                read: {
                  sessionId,
                  offset: 0,
                  source: {
                    kind: 'history' as const,
                    through: row.metadataThrough ?? latestKnown,
                    position: { ...row.position! },
                    attachmentIndex: index,
                  },
                },
              }))
            : undefined;
        if (
          (!markdownSegments || markdownSegments.length === 0) &&
          (!attachments || attachments.length === 0)
        )
          continue;
        items.push({
          ownerKey,
          sessionId,
          attachmentsFirst,
          markdownSegments,
          attachments,
        });
      }
    }
    activeBodySegmentMemo.prune(seenMemoKeys);
    return buildBodyImageDescriptors(items);
  };
  const bodyGallery = createBodyImageGallery({
    host,
    collectEntries: collectBodyImageEntries,
    canOpen: props.visible,
    onIdle: () => activeBodySegmentMemo.clear(),
  });
  effect(() => {
    if (!props.visible() && untracked(bodyGallery.viewing) !== null) {
      bodyGallery.close();
    }
  });
  const navigationItems = computed<TurnNavigationItem[]>(() => {
    const view = bakaView();
    const history = historyRows();
    const bakaTurns = view === 'baka' ? baka.turns() : undefined;
    return buildTurnNavigationItems({
      landmarks: landmarks(),
      starred: importantReplies.latestByTurn(),
      userRows: history.userRows.values(),
      rowsByTurn: history.byTurn,
      reading: reading(),
      bakaView: view,
      bakaMessagesForTurn: bakaTurns ? (turnKey) => bakaTurns.get(turnKey) ?? [] : undefined,
      onInvalidLandmark: () => {
        throw new UiError('A history landmark has no source turn identity.');
      },
    });
  });
  const turnOf = (entry: DisplayEntry) => {
    if (entry.kind === 'process') return entry.group.turnKey;
    if (entry.kind === 'quietSummary')
      return entry.followedByBakaTurnId ?? entry.turnKeys.at(-1) ?? null;
    if (entry.kind === 'quietTurn') return entry.turnKey;
    if (entry.kind === 'baka') return entry.turnId;
    if ('turnKey' in entry) return entry.turnKey ?? null;
    return null;
  };
  const entryTurn = (key: string) => {
    const entry = displayEntry(key);
    return entry ? turnOf(entry) : null;
  };
  // Chat shows day dividers and a New line above what was unread when this visit began. The
  // line is a snapshot: the read acknowledgements wait until it is taken and placed.
  const timelineMarks = platform.idiom !== 'terminal';
  useLocalDayClock(() => props.visible() && lifecycle() !== 'background');
  const chatVisit = signal<ChatVisit>({ phase: 'away' });
  let chatVisits = 0;
  const entryRowIds = (entry: DisplayEntry) =>
    entry.kind === 'row' ? [entry.rowId] : entry.kind === 'process' ? entry.group.rowIds : [];
  const ownEntry = (entry: DisplayEntry) => {
    if (entry.kind !== 'row') return false;
    const row = currentRow(entry.rowId);
    return row?.role === 'user' && row.origin === undefined;
  };
  const entryAccess = {
    key: (entry: DisplayEntry) => entry.key,
    turn: turnOf,
    time: (entry: DisplayEntry) => {
      if (entry.kind === 'call') return entry.call.startedAt;
      if (entry.kind === 'baka') return baka.forTurn(entry.turnId)[0]?.at;
      if (entry.kind === 'quietSummary') {
        for (const key of entry.turnKeys) {
          const at =
            projectedTurn(key)?.timing?.startedAt ?? historyRows().byTurn.get(key)?.[0]?.timestamp;
          if (at !== undefined) return at;
        }
        return undefined;
      }
      if (entry.kind === 'quietTurn') {
        return (
          projectedTurn(entry.turnKey)?.timing?.startedAt ??
          historyRows().byTurn.get(entry.turnKey)?.[0]?.timestamp
        );
      }
      for (const id of entryRowIds(entry)) {
        const at = currentRow(id)?.timestamp;
        if (at !== undefined) return at;
      }
      return undefined;
    },
    rows: entryRowIds,
    skip: (entry: DisplayEntry) =>
      entry.kind === 'call' || entry.kind === 'bakaWorking' || ownEntry(entry),
  };
  // Streaming replaces only the section it writes to; finished sections keep their heads and day keys.
  const sectionHeads = new WeakMap<
    DisplayEntry[],
    { zone: string | undefined; heads: TurnHead[] }
  >();
  const headsOf = (entries: DisplayEntry[], timeZone: string | undefined) => {
    const cached = sectionHeads.get(entries);
    if (cached && cached.zone === timeZone) return cached.heads;
    const { heads, complete } = turnHeads(entries, entryAccess);
    for (const head of heads) {
      if (head.at !== undefined) head.day = dayKey(head.at, timeZone);
    }
    // Baka reply times load after the section is built.
    if (complete && !entries.some((entry) => entry.kind === 'baka'))
      sectionHeads.set(entries, { zone: timeZone, heads });
    return heads;
  };
  const sameDays = (previous: Map<string, number>, next: Map<string, number>) =>
    previous.size === next.size && [...next].every(([key, at]) => previous.get(key) === at);
  const dayDividers = computed(
    () => {
      if (!timelineMarks || reading() !== 'chat') return new Map<string, number>();
      const timeZone = currentTimeZone();
      return dayMarks(
        displaySections().map((section) => headsOf(section, timeZone)),
        historyWindow()?.before == null,
        timeZone,
      );
    },
    { equals: sameDays },
  );
  const unreadKey = computed(() => {
    const visit = chatVisit();
    if (visit.phase === 'away' || visit.phase === 'capturing' || visit.phase === 'settling')
      return undefined;
    const boundary = visit.boundary;
    if (!boundary || reading() !== 'chat') return undefined;
    const sections = displaySections();
    if (boundary.kind === 'reply')
      return unreadReplyTurn(sections, entryAccess, (entry) =>
        entry.kind !== 'baka'
          ? null
          : baka.forTurn(entry.turnId).some((message) => message.sequence > boundary.through)
            ? 'unread'
            : 'read',
      );
    return unreadAfter(sections, entryAccess, boundary, historyWindow()?.before == null);
  });
  const isBakaMessageVisibleInChat = (message: BakaTranscriptMessage) =>
    isVisibleBakaMessage(message, sessionId);
  const mergedSummaryHeaders = computed(() =>
    resolveMergedSummaryHeaders(display(), {
      enabled: bakaMainChat(),
      hasVisibleBakaReply: (turnId) =>
        firstVisibleBakaGroupHeader(baka.forTurn(turnId), isBakaMessageVisibleInChat) !== null,
      isSummaryMergeable: (turnKey) => {
        const turn = projectedTurn(turnKey);
        if (!turn) return false;
        return isTurnSummaryMergeable({
          foldable: workFold(turn) !== 'unavailable',
          outcome: turnOutcome(turn),
        });
      },
      hasBoundaryBeforeEntry: (entryKey) => dayDividers().has(entryKey) || unreadKey() === entryKey,
    }),
  );
  const mergedBakaHeaderFor = (summaryKey: string) => {
    const turnId = mergedSummaryHeaders().summaryToBakaTurnId.get(summaryKey);
    if (!turnId) return undefined;
    return createMergedBakaHeaderProps({
      messages: () => baka.forTurn(turnId),
      sessionId,
      paneWidth: () => readingSize().width,
      highlighted: (firstSeq) =>
        highlightedAnchor() === `baka/${turnId}` ||
        (firstSeq !== null && highlightedBakaSequence() === firstSeq),
    });
  };
  const beginReadVisit = async () => {
    const ticket = ++chatVisits;
    if (!timelineMarks) {
      chatVisit.set({ phase: 'reading', boundary: null });
      return;
    }
    const syncKnownRead = () => {
      const latestKnown = untracked(() => props.knownSession?.(sessionId));
      if (
        latestKnown &&
        isKnownSessionNewerRead(
          untracked(() => readState()),
          latestKnown,
        )
      ) {
        acceptReadState(latestKnown);
      }
      return latestKnown;
    };
    const buildCapturePlan = (
      knownSession: AgentSession | undefined,
      hasPendingObserve: boolean,
    ) => {
      const observedRead = untracked(() => readState());
      return planReadVisitCapture({
        readRevision: observedRead.revision,
        readHasUnread: observedRead.hasUnread,
        readTailMessageId: observedRead.tailMessageId,
        hasPendingObserve,
        knownSession: knownSession
          ? {
              revision: knownSession.revision,
              hasUnread: knownSession.hasUnread,
              tailMessageId: knownSession.tailMessageId,
            }
          : undefined,
        bakaIdentity: untracked(() => baka.identity()),
        knownBakaSessionId: untracked(() => props.bakaSession?.()),
        sessionId,
      });
    };
    const known = syncKnownRead();
    const plan = buildCapturePlan(known, pendingObserve !== null);
    const readPositionFromState = (): ChatReadPosition | null => {
      const state = readState();
      if (!state.hasUnread) return null;
      return state.lastReadMessageId
        ? { kind: 'message', id: state.lastReadMessageId }
        : { kind: 'start' };
    };
    if (plan.observe === 'reuse' && !plan.awaitBakaIdentity && !plan.queryBakaOutbox) {
      const raw = readPositionFromState();
      chatVisit.set(raw ? { phase: 'settling', raw } : { phase: 'reading', boundary: null });
      return;
    }
    chatVisit.set({ phase: 'capturing' });
    try {
      if (plan.observe === 'await_pending') {
        await pendingObserve;
        if (!alive || ticket !== chatVisits) return;
        const freshKnown = syncKnownRead();
        if (untracked(() => readState().revision) >= 0) {
          const followUp = buildCapturePlan(freshKnown, false);
          if (followUp.observe === 'fetch') await observe();
        }
      } else if (plan.observe === 'fetch') {
        await observe();
      }
    } catch {
      // Without the previous position the visit shows no line.
    }
    if (!alive || ticket !== chatVisits) return;
    let raw = readPositionFromState();
    if (plan.awaitBakaIdentity) await baka.whenIdentified;
    if (
      alive &&
      ticket === chatVisits &&
      (plan.queryBakaOutbox || (plan.awaitBakaIdentity && baka.identity() === 'baka'))
    ) {
      raw = null;
      try {
        const outbox = await host.query('agent', 'bakaOutbox', { limit: 0, sessionId });
        if (!alive || ticket !== chatVisits) return;
        if (outbox.readThrough > bakaReadThrough()) localBakaReadThrough.set(outbox.readThrough);
        const through = bakaReadThrough();
        if (outbox.through > through) raw = { kind: 'reply', through, latest: outbox.through };
      } catch {
        // Without the outbox position the visit shows no line.
      }
    }
    if (!alive || ticket !== chatVisits) return;
    chatVisit.set(raw ? { phase: 'settling', raw } : { phase: 'reading', boundary: null });
  };
  // Baka Chat acknowledges replies through markBakaRead, which waits for the replies to load; the
  // session's own read position only needs the snapshot taken.
  const sessionReadHeld = () => {
    const visit = chatVisit();
    return (
      visit.phase === 'capturing' ||
      visit.phase === 'placing' ||
      (visit.phase === 'settling' && visit.raw.kind !== 'reply')
    );
  };
  const applyPlacingControl = (
    next: (
      control: PlacingControl<ChatReadPosition, ChatBoundary>,
    ) => PlacingControl<ChatReadPosition, ChatBoundary>,
  ) => {
    const current: PlacingControl<ChatReadPosition, ChatBoundary> = {
      visit: chatVisit(),
      ticket: chatVisits,
      interrupted: placingInterrupted,
      pausedAtUnread,
    };
    const updated = next(current);
    chatVisits = updated.ticket;
    placingInterrupted = updated.interrupted;
    pausedAtUnread = updated.pausedAtUnread;
    if (updated.visit !== current.visit) chatVisit.set(updated.visit);
  };
  const stopPlacing = () => applyPlacingControl(stopPlacingVisit);
  const cancelPlacing = () => applyPlacingControl(cancelPlacingVisit);
  const clearReadVisit = () => applyPlacingControl(clearReadVisitState);
  const endReadVisit = () => applyPlacingControl(endReadVisitState);
  let list: ListRef | undefined;
  const scrollToTurn = (turnKey: string) => {
    const index =
      reading() === 'trajectory'
        ? displayKeys().indexOf(trajectoryTurnKey(turnKey))
        : displayKeys().findIndex((key) => entryTurn(key) === turnKey);
    if (index >= 0)
      list?.scrollToIndex({ index, viewPosition: 0, viewOffset: historyInset(), animated: false });
  };
  const recordJumpDirection = (targetIndex: number) => {
    const keys = displayKeys();
    const visible = visibleRows();
    const currentIndex = keys.findIndex((entryKey) => visible.has(entryKey));
    if (currentIndex < 0 || targetIndex === currentIndex) return;
    if (targetIndex < currentIndex) {
      historyDirection = 'before';
      deferOlderUntilScroll = false;
    } else {
      historyDirection = 'after';
    }
  };
  const showAnchor = (
    key: string,
    highlight: boolean,
    options?: { preserveDirection?: boolean },
  ) => {
    const scrollKey = resolveMergedScrollTargetKey(key, mergedSummaryHeaders(), (turnId) => {
      const turn = projectedTurn(turnId);
      return turn !== undefined && turnExpanded(turn);
    });
    const index = displayKeys().indexOf(scrollKey);
    if (index < 0 || !list) return false;
    if (options?.preserveDirection) pendingJump.clear();
    else recordJumpDirection(index);
    historyScrollInput = 'idle';
    batch(() => {
      historyFollowPaused.set(true);
      innerReader.set(null);
      highlightedAnchor.set(highlight ? key : null);
    });
    clearTimeout(anchorHighlight);
    if (highlight) anchorHighlight = setTimeout(() => highlightedAnchor.set(null), 1400);
    list.scrollToIndex({
      index,
      viewPosition: 0,
      viewOffset: platform.idiom === 'terminal' ? 0 : ANCHOR_INSET + historyInset(),
      // A distant row can still have estimated geometry. Resolve its native
      // reading pin before drawing the destination rather than traversing it.
      animated: false,
    });
    return true;
  };
  const selectedTrajectoryRequestLocator = computed<RequestContextLocator | null>(() => {
    const entry = selectedTrajectory();
    if (!entry || entry.kind !== 'trajectory-request') return null;
    if (!entry.position || entry.through == null) return null;
    return {
      sessionId,
      through: entry.through,
      position: entry.position,
      attemptId: entry.request.attemptId,
    };
  });

  const requestContextStore = createRequestContextStore({
    active: () =>
      reading() === 'trajectory' &&
      selectedTrajectory()?.kind === 'trajectory-request' &&
      trajectoryRequestTab() === 'context',
    locator: selectedTrajectoryRequestLocator,
    read: (input) => host.query('agent', 'historyRequestContext', input),
  });

  const trajectoryContainerLayout = computed(() =>
    computeInspectorContainerLayout({
      containerWidth: trajectoryContainerWidth(),
      terminal: platform.idiom === 'terminal',
      surfaceMode: trajectorySurfaceMode(),
      dockedWidth: trajectoryDockedWidth(),
      activeTab: trajectoryRequestTab(),
    }),
  );

  const autoSidebar = createAutoSidebarController({
    isExpanded: () => sidebarPreferences.layout.expanded(),
    setExpanded: (expanded) => {
      void sidebarPreferences.layout
        .set(expanded)
        .catch((reason) => console.error('Updating sidebar preference', reason));
    },
  });
  cleanup(() => autoSidebar.restoreIfAutoCollapsed());

  effect(() => {
    if (platform.idiom === 'terminal') return;
    const layout = trajectoryContainerLayout();
    const open = reading() === 'trajectory' && selectedTrajectory() !== null;
    autoSidebar.sync({
      inspectorOpen: open,
      docked: layout.kind === 'docked',
      containerWidth: trajectoryContainerWidth(),
      inspectorWidth: layout.kind === 'docked' ? layout.width : 0,
    });
  });

  let dragStartWidth = DOCKED_DEFAULT_WIDTH;
  const trajectoryResizePan = PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: (_, gesture) => Math.abs(gesture.dx) >= 2,
    onPanResponderGrant: () => {
      dragStartWidth = untracked(trajectoryDockedWidth);
      trajectoryResizing.set(true);
    },
    onPanResponderMove: (_, gesture) => {
      trajectoryDockedWidth.set(clampDockedWidth(dragStartWidth - gesture.dx));
    },
    onPanResponderRelease: () => {
      trajectoryResizing.set(false);
    },
    onPanResponderTerminate: () => {
      trajectoryResizing.set(false);
    },
  });

  let pendingTrajectoryAnchor: string | null = null;
  const selectTrajectory = (key: string) => {
    if (selectedTrajectory() === null && !trajectorySideBySide()) pendingTrajectoryAnchor = key;
    if (inspectorOpen()) setInspectorOpen(false);
    trajectorySelection.set(key);
  };
  const openTrajectoryRequestExpanded = (key: string) => {
    selectTrajectory(key);
    trajectoryRequestTab.set('context');
    trajectorySurfaceMode.set('expanded');
  };
  const toggleTrajectorySurfaceMode = () => {
    if (trajectorySurfaceMode() === 'expanded') {
      trajectorySurfaceMode.set('docked');
    } else {
      if (selectedTrajectory()?.kind === 'trajectory-request') {
        trajectoryRequestTab.set('context');
      }
      trajectorySurfaceMode.set('expanded');
    }
  };
  const closeTrajectoryInspector = () => {
    pendingTrajectoryAnchor = null;
    trajectorySelection.set(null);
    trajectorySurfaceMode.set('docked');
    autoSidebar.restoreIfAutoCollapsed();
    if (!historyFollowPaused() && atHistoryTail()) resumeHistoryFollowing();
  };
  const selectTrajectoryRange = (selection: TrajectorySelection | null) => {
    cancelPendingRestore();
    cancelPlacing();
    batch(() => {
      trajectoryRange.set(selection);
      if (selection) historyFollowPaused.set(true);
    });
    if (!selection) return;
    const rangeKeys = trajectoryRangeKeys();
    const rangeTurns = trajectoryRangeTurns();
    const entries = display();
    let firstIndex = entries.findIndex(
      (entry) =>
        (entry.kind === 'trajectory-request' || entry.kind === 'trajectory-record') &&
        Boolean(rangeKeys?.has(entry.key)),
    );
    if (firstIndex < 0) {
      firstIndex = entries.findIndex(
        (entry) => entry.kind === 'trajectory-turn' && Boolean(rangeTurns?.has(entry.turnKey)),
      );
    }
    if (firstIndex >= 0) {
      list?.scrollToIndex({ index: firstIndex, viewPosition: 0.08, animated: false });
    }
  };
  const jumpTrajectoryEntry = (key: string) => {
    const entry = trajectoryByKey().get(key);
    if (!entry) return;
    cancelPendingRestore();
    cancelPlacing();
    batch(() => {
      trajectoryQuery.set('');
      if (trajectoryResolvedRange() !== null) {
        const inRange =
          entry.kind === 'trajectory-turn'
            ? Boolean(trajectoryRangeTurns()?.has(entry.turnKey))
            : Boolean(trajectoryRangeKeys()?.has(key));
        if (!inRange) trajectoryRange.set(null);
      }
      if (entry.turnKey !== null && trajectoryCollapsed().has(entry.turnKey))
        toggleTrajectoryTurn(entry.turnKey);
      if (entry.kind === 'trajectory-record' && entry.ancestorToolKeys.length > 0) {
        const expanded = new Set(trajectoryCollapsedTools());
        for (const ancestor of entry.ancestorToolKeys) expanded.delete(ancestor);
        trajectoryCollapsedTools.set(expanded);
      }
      if (entry.kind !== 'trajectory-turn') selectTrajectory(key);
      historyFollowPaused.set(true);
    });
    const index = displayKeys().indexOf(key);
    if (index >= 0) list?.scrollToIndex({ index, viewPosition: 0, animated: false });
    list?.focus();
  };
  const jumpTrajectoryTurn = (turnKey: string) => jumpTrajectoryEntry(trajectoryTurnKey(turnKey));
  const openTurnInTrajectory = (turnKey: string) => {
    const targetKey = trajectoryTurnKey(turnKey);
    const rowsAtTurn = historyRows().byTurn.get(turnKey);
    const row =
      rowsAtTurn?.find((item) => item.role === 'user' && !activityMessage(item.origin)) ??
      rowsAtTurn?.find((item) => item.position !== undefined) ??
      rowsAtTurn?.[0];
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    batch(() => {
      innerReader.set(null);
      reading.set('trajectory');
    });
    if (!trajectorySideBySide()) pendingTrajectoryAnchor = targetKey;
    const window = historyWindow();
    if (
      window
        ? window.view !== 'conversation'
        : windowTask !== null && windowTaskView !== 'conversation'
    ) {
      const position: HistoryPosition =
        window && row?.position
          ? {
              kind: 'row',
              position: row.position,
              field: row.field === 'thinking' ? 'thinking' : 'body',
            }
          : { kind: 'tail' };
      const through =
        window && position.kind === 'row' && row
          ? historyRowThrough(row, window.through)
          : (window?.through ?? null);
      void resetHistory(
        position,
        through,
        undefined,
        () => reading() === 'trajectory',
        'conversation',
      )
        .then((opened) => {
          if (opened && reading() === 'trajectory') jumpTrajectoryTurn(turnKey);
        })
        .catch(report);
    } else jumpTrajectoryTurn(turnKey);
  };
  const inspectToolInTrajectory = (rowId: string) => {
    const key = trajectoryRecordKey(rowId);
    if (!currentRow(rowId)) return;
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    batch(() => {
      innerReader.set(null);
      reading.set('trajectory');
    });
    if (!trajectorySideBySide()) pendingTrajectoryAnchor = key;
    const window = historyWindow();
    const row = currentRow(rowId);
    if (window?.view === 'chat' && row?.position) {
      void resetHistory(
        { kind: 'row', position: row.position, field: 'body' },
        historyRowThrough(row, window.through),
      )
        .then((opened) => {
          if (opened && reading() === 'trajectory') jumpTrajectoryEntry(key);
        })
        .catch(report);
    } else jumpTrajectoryEntry(key);
  };

  const readingPositionKnown = props.compact ? true : isConversationReadingPositionKnown(sessionId);
  const peekedRestore = props.compact ? null : peekConversationReadingPosition(sessionId);
  const opensAwayFromTail = !readingPositionKnown || Boolean(peekedRestore);
  let pendingRestore: ConversationReadingPosition | null = null;
  let initialScrollDone = props.side === true;
  // Mirrors initialScrollDone for the New line, which waits for the first scroll to settle.
  const initialScrolled = signal(initialScrollDone);
  const markInitialScrollDone = () => {
    initialScrollDone = true;
    initialScrolled.set(true);
  };
  const visualReadySettled = signal(false);
  let visualReadyFrame: ReturnType<typeof requestAnimationFrame> | undefined;
  const notifyVisualReady = () => {
    if (untracked(visualReadySettled) || !alive) return;
    visualReadySettled.set(true);
    props.onVisualReady?.(sessionId);
  };
  const scheduleVisualReady = () => {
    if (untracked(visualReadySettled) || visualReadyFrame !== undefined || !alive) return;
    if (typeof requestAnimationFrame === 'function') {
      visualReadyFrame = requestAnimationFrame(() => {
        visualReadyFrame = undefined;
        notifyVisualReady();
      });
    } else {
      notifyVisualReady();
    }
  };
  cleanup(() => {
    if (visualReadyFrame !== undefined) {
      cancelAnimationFrame(visualReadyFrame);
      visualReadyFrame = undefined;
    }
  });
  const hasMissingAssistantPrefix = () =>
    historyRows().ordered.some(
      (row) =>
        row.role === 'assistant' &&
        row.field === 'body' &&
        !row.tool &&
        !row.sourceCitation &&
        !hasTextPrefix(row),
    );
  const prefixFillExhausted = signal(false);
  const fillingAssistantPrefix = signal(false);
  let prefixFillOwner: object | null = null;
  let prefixFillTask: Promise<void> | null = null;
  let prefixFillForce = false;
  const PREFIX_FILL_MAX_PAGES = 8;
  const isActiveOrStaging = () => props.visible() || Boolean(props.staging?.());
  const pendingPrefixFill = () =>
    fillingAssistantPrefix() ||
    (!visualReadySettled() &&
      isActiveOrStaging() &&
      historyWindow()?.before != null &&
      !prefixFillExhausted() &&
      hasMissingAssistantPrefix());
  const fillMissingAssistantPrefixes = (options?: { force?: boolean }): Promise<void> => {
    const force = options?.force === true;
    const owner = historyWindow();
    if (
      !alive ||
      !owner ||
      !owner.before ||
      !ownsWindow(owner.identity) ||
      (!force && !isActiveOrStaging()) ||
      !hasMissingAssistantPrefix()
    ) {
      return Promise.resolve();
    }
    if (prefixFillOwner === owner.identity && prefixFillTask !== null) {
      if (force) prefixFillForce = true;
      return prefixFillTask;
    }
    prefixFillOwner = owner.identity;
    prefixFillForce = force;
    prefixFillExhausted.set(false);
    fillingAssistantPrefix.set(true);
    const task = (async () => {
      try {
        for (let pages = 0; pages < PREFIX_FILL_MAX_PAGES; pages++) {
          const current = historyWindow();
          if (
            !alive ||
            (!prefixFillForce && !untracked(isActiveOrStaging)) ||
            !current ||
            current.identity !== owner.identity ||
            !ownsWindow(owner.identity) ||
            !current.before ||
            !hasMissingAssistantPrefix()
          ) {
            return;
          }
          const loaded = await loadOlder();
          if (!loaded) break;
        }
        if (alive && ownsWindow(owner.identity) && hasMissingAssistantPrefix()) {
          prefixFillExhausted.set(true);
        }
      } finally {
        if (prefixFillOwner === owner.identity) {
          prefixFillOwner = null;
          prefixFillTask = null;
          prefixFillForce = false;
          fillingAssistantPrefix.set(false);
        }
      }
    })();
    prefixFillTask = task;
    return task;
  };
  effect(() => {
    if (visualReadySettled()) return;
    if (!isActiveOrStaging()) return;
    if (transcriptStatus().kind === 'failed') {
      untracked(notifyVisualReady);
      return;
    }
    if (!ready() || !initialScrolled()) return;
    if (historyWindow()?.before != null && !prefixFillExhausted() && hasMissingAssistantPrefix()) {
      untracked(fillMissingAssistantPrefixes);
      return;
    }
    untracked(scheduleVisualReady);
  });
  let scrollSaveTimer: ReturnType<typeof setTimeout> | undefined;
  const cancelPendingRestore = () => {
    pendingRestore = null;
    markInitialScrollDone();
  };
  const cancelScrollSave = () => {
    clearTimeout(scrollSaveTimer);
    scrollSaveTimer = undefined;
  };
  /** The New line, not the reader, paused following; sending resumes it. */
  let pausedAtUnread = false;
  /** A gesture ended the placing; its first movement says whether the reader left the end. */
  let placingInterrupted = false;
  /** Heights of the rows laid out now; the list only estimates the others. */
  const rowHeights = createRowHeightTracker();
  const canOpenAtUnread = () =>
    !props.side &&
    pendingRestore === null &&
    !historyFollowPaused() &&
    atHistoryTail() &&
    navigation() === null &&
    runId() === null;
  // Rows start at estimated sizes and Markdown reflows after its first layout, so where the unread
  // starts is only known once two looks agree. Jump as soon as it is above; the read
  // acknowledgements wait for the end of this.
  const placeUnread = async (visit: Extract<ChatVisit, { phase: 'placing' }>) => {
    let state = INITIAL_UNREAD_PLACING;
    let resumeFollowing = false;
    for (let look = 0; look < PLACING_LOOKS; look++) {
      const [start, frame] = await Promise.all([
        list?.measureScrollPosition().catch(() => null),
        list?.measure().catch(() => null),
      ]);
      // Leaving, sending or scrolling meanwhile has replaced the visit.
      if (!alive || chatVisit() !== visit) return;
      const anchor = unreadKey();
      const keys = anchor === undefined ? [] : displayKeys();
      const index = anchor === undefined ? -1 : keys.indexOf(anchor);
      const step = stepUnreadPlacing(state, {
        index,
        canOpen: canOpenAtUnread(),
        viewport:
          start && frame
            ? {
                index: start.index,
                offset: start.offset + historyInset(),
                height: frame.bounds.size.height - historyInset(),
              }
            : null,
        count: keys.length,
        height: (row) => rowHeights.get(keys[row]!),
        inset: ANCHOR_INSET,
        tolerance: historyFollowThreshold,
        padding: historyPadding,
        endTolerance: historyEndTolerance,
      });
      if (step.kind === 'done') {
        resumeFollowing = step.resumeFollowing;
        break;
      }
      if (step.kind === 'jump') {
        if (!anchor || !showAnchor(anchor, false, { preserveDirection: true })) {
          resumeFollowing = false;
          break;
        }
        state = step.state;
        pausedAtUnread = true;
      } else {
        state = step.state;
      }
      resumeFollowing = state.jumped && state.fits;
      await new Promise((resolve) => setTimeout(resolve, PLACING_INTERVAL));
      if (!alive || chatVisit() !== visit) return;
    }
    if (resumeFollowing) resumeHistoryFollowing();
    if (chatVisit() === visit) chatVisit.set({ phase: 'reading', boundary: visit.boundary });
  };
  // Once history and, in Baka Chat, the unread replies are on screen, open at the New line when it
  // sits above what the list shows at its end. A saved reading position wins.
  effect(() => {
    const visit = chatVisit();
    if (visit.phase !== 'settling' || !ready() || visibleRows().size === 0) return;
    const raw = visit.raw;
    if (raw.kind === 'reply' && (baka.latest()?.sequence ?? 0) < raw.latest) return;
    if (!initialScrolled()) return;
    untracked(() => {
      const boundary = readBoundary(raw);
      if (boundary === null || !canOpenAtUnread()) {
        chatVisit.set({ phase: 'reading', boundary });
        return;
      }
      const placing = { phase: 'placing', boundary } as const;
      chatVisit.set(placing);
      void placeUnread(placing);
    });
  });
  const readBoundary = (raw: ChatReadPosition): ChatBoundary | null => {
    if (raw.kind !== 'message') return raw;
    const read = rows().findLast((row) => row.messageId === raw.id);
    if (!read) return null;
    return { kind: 'after', rowId: stableRowId(read), turn: read.turnId ?? undefined };
  };
  const resumeHistoryFollowing = (animated = false) => {
    cancelPendingRestore();
    cancelScrollSave();
    cancelPlacing();
    pendingJump.clear();
    if (!props.compact) clearSessionReadingPosition(sessionId);
    historyFollowPaused.set(false);
    innerReader.set(null);
    // Replace the list's reading anchor when manual scrolling reaches the end.
    list?.scrollToEnd({ animated: animated && !reduceMotion() });
  };
  // What the reader opened while the list followed its end. The end stays put until all of it
  // is closed again, unless they have scrolled since.
  const opened = new Set<string>();
  let openedAt = 0;
  const holdWhileOpen = (key: string, open: boolean) => {
    const here = historyEnd.offset;
    if (open) {
      if (!historyFollowPaused()) {
        opened.clear();
        openedAt = here;
      }
      if (!historyFollowPaused() || opened.size > 0) opened.add(key);
      historyFollowPaused.set(true);
      // Replace the source reading anchor before the opened rows come in.
      list?.scrollToOffset({ offset: here, animated: false });
    } else if (opened.delete(key) && opened.size === 0) {
      if (historyFollowPaused() && Math.abs(here - openedAt) <= historyEndTolerance)
        resumeHistoryFollowing();
    }
  };
  const latestActivity = (turnId = runTurn()) =>
    reading() === 'chat'
      ? projection().entries.findLast(
          (entry) => entry.kind === 'process' && entry.turnKey === turnId,
        )
      : undefined;
  const followLatestActivity = (turnId = runTurn()) => {
    const entry = latestActivity(turnId);
    if (entry?.kind !== 'process') return;
    const state = groupState(entry.key);
    state.following.set(true);
    if (state.open()) loadGroupSteps(entry.key, 'end');
    if (state.list) state.list.scrollToEnd({ animated: false });
    else state.opening = 'bottom';
  };
  const resumeHistoryAtEnd = (offset: number) => {
    if (
      historyEnd.maxOffset - offset > historyFollowThreshold ||
      (!historyFollowPaused() && innerReader() === null) ||
      (reading() === 'trajectory' && trajectoryResolvedRange() !== null) ||
      !atHistoryTail()
    )
      return;
    if (innerReader() !== null) followLatestActivity();
    resumeHistoryFollowing();
  };
  let alive = true;
  let subscription: Subscription | null = null;
  let readFailure: { stream: Subscription; reason: unknown } | null = null;
  let refreshFrom: { position: HistoryRowAddress; order: HistoryOrder; field: string } | null =
    null;
  let latestKnown = 0;
  let watchLast = 0;
  let runThrough = 0;
  let predictionTriggerTurn: string | null = null;
  let followTask: Promise<void> | null = null;
  let followAgain = false;
  let historyIdentity: object = {};
  let historyDirection: 'before' | 'after' | null = null;
  const pendingJump = createHistoryPagingJump();
  let pendingJumpToken = 0;
  let deferOlderUntilScroll = false;
  let windowTask: Promise<boolean> | null = null;
  let windowTaskView: HistoryListView | null = null;
  let historyDestination: {
    position: HistoryPosition;
    explicit: boolean;
    failed: boolean;
  } = {
    position: { kind: 'tail' },
    explicit: false,
    failed: false,
  };
  let olderTask: Promise<boolean> | null = null;
  let newerTask: Promise<boolean> | null = null;
  let attemptedRead: {
    revision: number;
    messageId: string;
    exposure: object;
  } | null = null;
  const landmarkEligibility = (): LandmarkEligibility =>
    bakaView() === 'baka' ? 'baka' : 'ordinary';
  const landmarkRefresh = createLandmarkRefreshState(landmarkEligibility());
  let draftRevision = 0;
  let persistedDraftText = '';
  let draftReload = 0;
  let draftReloadTask: Promise<void> | null = null;
  let pendingDraft: ComposerDraftEdit | null = null;
  let saveTask: Promise<void> | null = null;
  // From Enter until the send is reserved, the saved draft must stay the
  // revision being sent. Edits made meanwhile show at once and are saved after.
  let holding = false;
  let heldDraft: ComposerDraftEdit | null = null;
  let restoringQuotes: readonly QuoteRef[] = [];
  const autoSend = signal<{ text: string; first?: boolean } | null>(null);
  const attachments = createAttachmentDraft({
    sessionId,
    client,
    focus: props.focusComposer,
    changed() {
      if (!alive || !draftReady()) return;
      queueDraft({ text: draft(), quotes: quotes(), ...attachments.snapshot() });
    },
  });

  const report = (
    reason: unknown,
    fallback: MessageKey = 'Could not load conversation history.',
  ) => {
    if (alive) error.set(errorText(reason, fallback));
  };
  let mergeInspectorRows: (changed: readonly Row[]) => void = () => {};
  let fillingRoomTurn: object | null = null;
  const fillRoomTurn = async (owner: object, key: string) => {
    if (fillingRoomTurn === owner) return;
    fillingRoomTurn = owner;
    try {
      const pending = olderTask;
      if ((await pending) === false) return;
      while (
        ownsWindow(owner) &&
        reading() === 'chat' &&
        historyWindow()?.before &&
        historyTurnKey(historyRows().ordered[0]) === key &&
        roomTurnNeedsBackfill(historyRows().byTurn.get(key))
      ) {
        if (!(await loadOlder())) return;
      }
    } finally {
      if (fillingRoomTurn === owner) fillingRoomTurn = null;
    }
  };
  const mergePage = (chunks: AgentHistoryChunk[], through: number, older = false) => {
    const current = historyRows();
    const changed = mergeHistoryPage(chunks, (key) => current.byKey.get(key), older, through);
    if (changed.length) {
      liveMotion.seed(changed.map(stableRowId));
      current.put(changed);
      historyRows.set(current);
      mergeInspectorRows(changed);
      const window = historyWindow();
      if (window?.before && reading() === 'chat') {
        const first = historyTurnKey(current.ordered[0]);
        if (
          first !== undefined &&
          changed.some((row) => historyTurnKey(row) === first) &&
          roomTurnNeedsBackfill(current.byTurn.get(first))
        )
          void fillRoomTurn(window.identity, first).catch(report);
      }
    }
    return current;
  };
  const publishHistory = (
    chunks: AgentHistoryChunk[],
    through: number,
    older = false,
    coveredFrom?: number,
    windowStart?: number,
  ) => {
    batch(() => {
      const canonical = mergePage(chunks, through, older);
      overlay.history(canonical.byId, atHistoryTail() ? through : null, coveredFrom, windowStart);
      publishOverlay();
      const currentPending = pendingMessages();
      const nextPending = currentPending.filter(
        (row) => !canonical.byMessage.has(`${row.messageId}/${row.field}`),
      );
      if (nextPending.length !== currentPending.length) pendingMessages.set(nextPending);
    });
    hydrateAttachmentMetadata();
  };
  const executorTextChanges = new Set<string>();
  const toolSettlements = new PendingToolSettlements();
  let reconcilePendingOnTail = false;
  const requestMetadata = (row: Pick<Row, 'position' | 'order' | 'field'> | undefined) => {
    if (!row?.position || !row.order) return;
    const next = { position: row.position, order: row.order, field: row.field };
    const order = (a: typeof next, b: typeof next) =>
      compareHistoryOrder(a.order, b.order) ||
      Number(a.field === 'body') - Number(b.field === 'body');
    if (refreshFrom === null || order(next, refreshFrom) < 0) refreshFrom = next;
    followAgain = true;
  };
  const publishMetadata = (chunks: AgentHistoryChunk[], through: number): boolean => {
    const current = historyRows();
    const changed = new Map<string, Row>();
    for (const chunk of chunks) {
      const key = historyChunkKey(chunk);
      const row = changed.get(key) ?? current.byKey.get(key);
      if (!row) continue;
      const next = replaceHistoryMetadata(row, chunk, through);
      if (next !== row) changed.set(key, next);
    }
    if (changed.size) {
      const updated = [...changed.values()].sort(compareRows);
      current.put(updated);
      historyRows.set(current);
      mergeInspectorRows(updated);
    }
    if (!current.missingAttachments.size) attachmentMetadataFailed.set(false);
    return changed.size > 0;
  };
  const chatHistoryView = (): HistoryListView =>
    platform.idiom !== 'terminal' && reading() === 'chat' ? 'chat' : 'conversation';
  const syncBakaOutboxCoverage = () => {
    if (bakaView() !== 'baka') return;
    let oldest: number | null = null;
    for (const row of historyRows().ordered) {
      const start = rowStartTimestamp(row);
      if (start !== null && (oldest === null || start < oldest)) {
        oldest = start;
      }
    }
    if (oldest !== null) void baka.ensureCoveredBefore(oldest);
  };
  effect(() => {
    if (stableBakaView() === 'baka') {
      untracked(() => syncBakaOutboxCoverage());
    }
  });
  const historyPageChars = (page: CachedHistoryPage): number => {
    let chars = 0;
    for (const chunk of page.chunks) chars += chunk.text.length;
    return chars;
  };
  const history = async (
    through: number | null,
    position: HistoryPosition,
    view: HistoryListView | 'turn' | 'steps' = 'conversation',
    thought?: HistoryCursor,
    workThrough?: number,
  ) => {
    const read = async () => {
      const page = await host.query('agent', 'history', {
        sessionId,
        through,
        position,
        includeThinking: true,
        view,
        ...(thought ? { thought } : {}),
        ...(workThrough !== undefined ? { workThrough } : {}),
      });
      if (page.kind !== 'ready') throw new Error('Expected conversation history.');
      if (page.through === null || (through !== null && page.through !== through))
        throw new UiError('History changed its requested fence.');
      return { ...page, through: page.through };
    };
    if (
      props.historyCache &&
      through === null &&
      position.kind === 'tail' &&
      thought === undefined &&
      workThrough === undefined &&
      (view === 'chat' || view === 'conversation')
    ) {
      const page = await props.historyCache.readTail(sessionId, view, read);
      if (page !== null) return page;
      if (!alive) throw new Error('agent_observation_cancelled');
    }
    return read();
  };
  const ownsWindow = (identity: object) => alive && historyIdentity === identity;
  // Tail, recall, Home and turn navigation open the same bidirectional window.
  // Superseded reads can finish, but never publish into its replacement.
  const resetHistory = (
    position: HistoryPosition,
    through: number | null,
    verify?: (page: ConversationHistoryPage) => void,
    current: () => boolean = () => true,
    view: HistoryListView = chatHistoryView(),
  ): Promise<boolean> => {
    if (!current()) return Promise.resolve(false);
    const identity = {};
    const destination = historyDestination;
    const jumpToTail = position.kind === 'tail' && navigation()?.kind === 'tail';
    const canPublish = () => {
      if (!ownsWindow(identity)) return false;
      // Focus can cancel navigation before the reader has its first page.
      // Keep that initial hydration; its cleared target cannot restore focus.
      if (historyDestination === destination && (current() || historyWindow() === null))
        return true;
      const previous = historyWindow();
      if (previous) historyWindow.set({ ...previous, identity });
      return false;
    };
    historyIdentity = identity;
    historyDirection = null;
    pendingJump.clear();
    for (const state of groupStates.values()) {
      if (state.revealRow !== undefined) {
        state.revealRow = undefined;
        state.requestFocus = false;
      }
    }
    olderTask = null;
    newerTask = null;
    followTask = null;
    followAgain = false;
    refreshFrom = null;
    const cacheGeneration = props.historyCache?.generation(sessionId);
    const task = (async () => {
      let location = position;
      let page: Awaited<ReturnType<typeof history>>;
      for (;;) {
        page = await history(through, location, view);
        if (!canPublish()) return false;
        verify?.(page);
        through = page.through;
        if (page.chunks.length) break;
        const reverse = location.kind === 'tail' || location.kind === 'before';
        const cursor = reverse ? page.before : page.after;
        if (cursor) {
          location = reverse ? { kind: 'before', cursor } : { kind: 'after', cursor };
        } else {
          const returningToChat = view === 'chat' && historyWindow()?.view === 'conversation';
          if (!returningToChat || location.kind !== 'row' || verify) break;
          position = { kind: 'tail' };
          location = position;
        }
      }
      if (!canPublish()) return false;
      latestKnown = Math.max(latestKnown, page.through);
      batch(() => {
        deferOlderUntilScroll = jumpToTail;
        if (jumpToTail) historyScrollInput = 'idle';
        historyRows.set(new HistoryRows());
        batchExport.exit();
        toolSettlements.clear();
        reconcilePendingOnTail = false;
        turnPages.clear();
        stepWindows.clear();
        historyWindow.set({
          identity,
          view,
          through: page.through,
          before: page.before,
          after: page.after,
        });
        publishHistory(
          page.chunks,
          page.through,
          false,
          page.after === null && page.before === null ? 0 : undefined,
        );
        if (!liveMotion.isHydrated()) {
          liveMotion.seed(historyRows().byId.keys());
          liveMotion.seed(liveRows().byId.keys());
          liveMotion.seed(shownPending().map(stableRowId));
          liveMotion.markHydrated();
        }
        ready.set(true);
        historyFollowPaused.set(
          position.kind !== 'tail' || (pendingRestore !== null && !jumpToTail),
        );
        innerReader.set(null);
      });
      untracked(() => {
        indexedSections();
        const projectedTurns = new Set<string>();
        for (const section of projectionSections()) {
          for (const key of section.turns.keys()) projectedTurns.add(key);
        }
        pruneConversationWindowStates({
          rowStates,
          turnStates,
          groupStates,
          history: historyRows(),
          liveById: liveRows().byId,
          liveRows: live(),
          pendingIds: new Set(shownPending().map((row) => stableRowId(row))),
          entriesByKey,
          projectedTurns,
        });
        if (reading() === 'chat') {
          for (const key of quietGroupStates.keys()) {
            if (!entriesByKey.has(key)) quietGroupStates.delete(key);
          }
        }
      });
      for (const [key, state] of turnStates) {
        if (
          state.expanded() === true &&
          historyRows()
            .byTurn.get(key)
            ?.some((row) => row.foldedWork)
        )
          loadTurnWork(key);
      }
      syncBakaOutboxCoverage();
      if (position.kind === 'tail' && page.after === null && cacheGeneration !== undefined) {
        props.historyCache?.setIfGeneration(
          sessionId,
          view,
          page,
          historyPageChars(page),
          cacheGeneration,
        );
      }
      if (page.before !== null && hasMissingAssistantPrefix()) {
        deferOlderUntilScroll = false;
        fillMissingAssistantPrefixes();
      }
      if (subscription && page.after === null && latestKnown > page.through)
        void follow().catch(report);
      return true;
    })()
      .catch((reason) => {
        if (!canPublish()) return false;
        if (historyDestination === destination) destination.failed = true;
        // Keep the existing viewport usable after a failed exact lookup.
        // Its old in-flight requests stay revoked.
        const previous = historyWindow();
        if (previous) historyWindow.set({ ...previous, identity });
        throw reason;
      })
      .finally(() => {
        if (windowTask === task) {
          windowTask = null;
          windowTaskView = null;
        }
      });
    windowTask = task;
    windowTaskView = view;
    return task;
  };
  const loadTurnPages = (key: string, through: number, start: HistoryPosition): void => {
    const previous = turnPages.get(key);
    if (previous?.task) {
      previous.wanted = Math.max(previous.wanted ?? 0, through);
      return;
    }
    if (previous && previous.through >= through) return;
    const state: NonNullable<typeof previous> = { through, after: previous?.after ?? null };
    turnPages.set(key, state);
    state.task = (async () => {
      let cursor: HistoryPosition = state.after ? { kind: 'after', cursor: state.after } : start;
      for (;;) {
        const page = await history(through, cursor, 'turn');
        if (!alive || turnPages.get(key) !== state) return;
        mergePage(page.chunks, through);
        const last = page.chunks.at(-1);
        if (last)
          state.after = last.work?.end ?? {
            position: last.position,
            field: last.field,
            offset: last.offset,
          };
        if (page.after === null) break;
        cursor = { kind: 'after', cursor: page.after };
      }
    })()
      .catch((reason) => {
        if (turnPages.get(key) !== state) return;
        turnPages.delete(key);
        report(reason);
      })
      .finally(() => {
        state.task = undefined;
        if (state.wanted !== undefined && turnPages.get(key) === state)
          loadTurnPages(key, state.wanted, start);
      });
  };
  const loadTurnWork = (key: string) => {
    const owner = historyWindow();
    const first = historyRows()
      .byTurn.get(key)
      ?.find((row) => row.foldedWork && row.position);
    if (!owner || !first?.position) return;
    loadTurnPages(key, first.metadataThrough ?? owner.through, {
      kind: 'row',
      position: first.position,
      field: 'body',
    });
  };
  // Every image-bearing tool of a Turn, read page by page when a viewer asks for them.
  const turnImageTools = async (key: string): Promise<HistoryTool[]> => {
    const rows = historyRows().byTurn.get(key) ?? [];
    const anchor =
      rows.find((row) => row.foldedWork && row.position) ??
      rows.find((row) => row.position?.kind === 'live' && row.role !== 'user');
    if (!anchor?.position || latestKnown === 0) return [];
    const through = latestKnown;
    const tools: HistoryTool[] = [];
    try {
      let after: number | null = null;
      do {
        const page: { tools: HistoryTool[]; next?: number | null } = await host.query(
          'agent',
          'historyImages',
          {
            sessionId,
            through,
            position: anchor.position,
            ...(after === null ? {} : { after }),
          },
        );
        tools.push(...page.tools);
        after = page.next ?? null;
      } while (after !== null && alive);
    } catch (reason) {
      report(reason);
      return [];
    }
    return tools;
  };
  const currentProcessGroup = (key: string): ProcessGroup | undefined => {
    const entry = displayEntry(key);
    return entry?.kind === 'process' ? entry.group : undefined;
  };
  const hasMoreGroupStepsAfter = (group: ProcessGroup) => {
    const id = group.workRowId;
    if (!id) return false;
    const window = stepWindows.get(id);
    if (!window) return group.closed;
    return window.after !== null || (window.reading && window.through < 0);
  };
  const loadGroupSteps = (key: string, request?: ActivityPage): void => {
    const current = currentProcessGroup(key);
    const id = current?.workRowId;
    const owner = historyWindow();
    const row = id && historyRows().byId.get(id);
    if (!current || !id || !owner || !row || !row.work || !row.position) return;
    const reader = groupState(key);
    if (!reader.open()) return;
    const through = historyRowThrough(row, owner.through);
    let state = stepWindows.get(id);
    const edge = request === 'start' ? 'before' : request === 'end' ? 'after' : undefined;
    const direction = request === 'before' || request === 'after' ? request : edge;
    let position: HistoryPosition;
    if (!state) {
      const fromStart = edge ? edge === 'before' : current.closed;
      position = fromStart
        ? { kind: 'row', position: row.position, field: row.field as 'body' | 'thinking' }
        : { kind: 'row_end', position: row.work.end.position, field: row.work.end.field ?? 'body' };
      state = { before: null, after: null, last: null, through: -1, reading: false };
      stepWindows.set(id, state);
    } else {
      if (edge) state.seek = edge;
      if (state.reading) {
        if (!edge && direction) state.pending = direction;
        return;
      }
      if (direction) {
        const cursor = state[direction];
        if (!cursor) {
          if (edge) state.seek = undefined;
          return;
        }
        position = { kind: direction, cursor };
      } else {
        const cursor = groupStepsFollowCursor(row, state, through, (stepKey) =>
          historyRows().byKey.get(stepKey),
        );
        if (!cursor) return;
        position = { kind: 'after', cursor };
      }
    }
    const window = state;
    window.reading = true;
    const read = toolSettlements.beginRead(through);
    void history(through, position, 'steps')
      .then((page) => {
        if (!alive || stepWindows.get(id) !== window) {
          const currentWindow = historyWindow();
          toolSettlements.endRead(read, currentWindow?.through, currentWindow?.after === null);
          return;
        }
        if (position.kind !== 'after') window.before = page.before;
        if (position.kind !== 'before') {
          window.after = page.after;
          window.through = through;
          const last = page.chunks.at(-1);
          if (last)
            window.last = page.after ?? {
              position: last.position,
              field: last.field,
              offset: last.totalBytes,
            };
        }
        const canonical = mergePage(page.chunks, through, position.kind === 'before');
        const currentWindow = historyWindow();
        const tailFollowing = currentWindow?.after === null;
        const staleSettled = toolSettlements.observeMergedPage(
          page.chunks,
          through,
          canonical.pendingTools,
          currentWindow?.through,
          tailFollowing,
        );
        toolSettlements.endRead(read, currentWindow?.through, tailFollowing);
        if (staleSettled) void follow().catch(report);
        window.reading = false;
        const pending = window.pending;
        window.pending = undefined;
        const latest = currentProcessGroup(key);
        if (!reader.open() || !latest) {
          window.seek = undefined;
          return;
        }
        if (window.seek) {
          const target = window.seek;
          if (window[target]) {
            loadGroupSteps(key, target);
            return;
          }
          window.seek = undefined;
          if (target === 'before') reader.list?.scrollToOffset({ offset: 0, animated: false });
          else reader.list?.scrollToEnd({ animated: false });
        }
        // A page of receipts may add no visible rows. Keep looking until the list can scroll.
        if (pending && window[pending]) loadGroupSteps(key, pending);
        else if (latest.rowIds.length === 0 && (window.before || window.after))
          loadGroupSteps(key, window.before ? 'before' : 'after');
        else if (!latest.closed && reader.following() && window.after) loadGroupSteps(key, 'after');
        else loadGroupSteps(key);
      })
      .catch((reason) => {
        const currentWindow = historyWindow();
        toolSettlements.endRead(read, currentWindow?.through, currentWindow?.after === null);
        if (!alive || stepWindows.get(id) !== window) return;
        window.reading = false;
        window.pending = undefined;
        window.seek = undefined;
        if (window.through < 0) stepWindows.delete(id);
        report(reason);
      });
  };
  const hydrateAttachmentMetadata = () => {
    for (const rowKey of historyRows().missingAttachments) {
      const row = historyRows().byKey.get(rowKey)!;
      if (!row.position) continue;
      const through = row.metadataThrough!;
      const key = `${row.key}/${through}`;
      if (attachmentMetadataReads.has(key)) continue;
      attachmentMetadataReads.add(key);
      const position = { ...row.position };
      // A tail fragment can omit the first-fragment metadata. Read just that
      // row's first page; its text never changes the loaded window or anchor.
      void history(through, { kind: 'row', position, field: 'body' })
        .then((page) => {
          if (!alive) return;
          const current = historyRows().byKey.get(row.key);
          if (
            !current ||
            current.messageId !== row.messageId ||
            current.metadataThrough !== through
          )
            return;
          const first = page.chunks.find(
            (chunk) => sameHistoryRow(chunk.position, position) && chunk.field === 'body',
          );
          if (
            !first ||
            first.offset !== 0 ||
            first.messageId !== row.messageId ||
            first.role !== 'user'
          )
            throw new UiError('The original attachment metadata could not be verified.');
          publishMetadata([first], through);
        })
        .catch((reason) => {
          const current = historyRows().byKey.get(row.key);
          if (
            alive &&
            current &&
            current.messageId === row.messageId &&
            current.metadataThrough === through &&
            current.attachments === undefined
          ) {
            attachmentMetadataFailed.set(true);
            report(reason);
          }
        })
        .finally(() => attachmentMetadataReads.delete(key));
    }
  };
  const retryAttachmentMetadata = (owner: string) => {
    if (!alive || owner !== sessionId) return;
    attachmentMetadataFailed.set(false);
    error.set('');
    hydrateAttachmentMetadata();
  };
  const readLandmarks = (through: number, eligibility = landmarkEligibility()) => {
    const ticket = beginLandmarkRequest(landmarkRefresh, through, eligibility);
    if (!ticket) return;
    void host
      .query('agent', 'historyLandmarks', { sessionId, through })
      .then((page) => {
        if (page.through !== through)
          throw new UiError('Turn landmarks changed their requested fence.');
        if (alive && applyLandmarkResponse(landmarkRefresh, ticket))
          landmarks.set({ through: page.through, items: page.landmarks });
      })
      .catch((reason) => {
        if (!alive || !failLandmarkRequest(landmarkRefresh, ticket)) return;
        report(reason);
      });
  };
  effect(() => {
    const eligibility = landmarkEligibility();
    if (eligibility !== landmarkRefresh.eligibility && latestKnown > 0) {
      readLandmarks(latestKnown, eligibility);
    }
  });
  const acceptReadState = (session: AgentSession, through = readState().through) => {
    if (session.id !== sessionId) throw new UiError('The Host observed a different conversation.');
    if (session.revision >= readState().revision)
      readState.set({
        revision: session.revision,
        through,
        hasUnread: session.hasUnread,
        tailMessageId: session.tailMessageId,
        lastReadMessageId: session.lastReadMessageId ?? null,
      });
  };
  let pendingObserve: Promise<void> | null = null;
  let settledNoBackendRunId: string | null = null;
  const observe = async () => {
    let settle!: () => void;
    const pending = new Promise<void>((resolve) => {
      settle = resolve;
    });
    pendingObserve = pending;
    try {
      const observed = await host.query('agent', 'observe', { sessionId });
      if (!alive) return observed;
      if (observed.session.id !== sessionId)
        throw new UiError('Host observed a different session.');
      acceptReadState(observed.session, observed.through);
      latestKnown = Math.max(latestKnown, observed.through);
      if (observed.session.revision >= sessionRevision()) {
        const nextBackend = observed.session.backend ?? observed.rememberedBackend ?? null;
        batch(() => {
          sessionRevision.set(observed.session.revision);
          title.set(observed.session.title);
          parentSessionId.set(observed.session.parentSessionId);
          archived.set(observed.session.archived);
          workspace.set(observed.session.workspace.path);
          permissions.observe(observed.session);
          if (!sameBackend(backend(), nextBackend)) backend.set(nextBackend);
        });
      }
      readLandmarks(observed.through);
      if (observed.through >= runThrough) {
        if (subscription === null) {
          overlay.observe(observed);
          publishOverlay();
        }
        const completedTurn = observed.lastCompletedTurnId;
        lastCompletedTurn.set(completedTurn);
        const trigger = predictionTrigger({
          completedTurnId: completedTurn,
          activeTurnId: observed.run?.turnId ?? null,
          previousActiveTurnId: runTurn(),
          completedEventTurnId: predictionTriggerTurn,
        });
        if (trigger === 'live') predictionTriggerTurn = completedTurn;
        metrics.set(observed.metrics ?? null);
        latestRunId.set(observed.latestRunId ?? observed.run?.runId ?? null);
        if (observed.run) {
          settledNoBackendRunId = null;
          run.set(observed.run.state);
          runId.set(observed.run.runId);
          runBackend.set(observed.run.backend);
          runTurn.set(observed.run.turnId);
        } else {
          const activeRunId = runId();
          if (activeRunId !== null) {
            settledNoBackendRunId = activeRunId;
          } else {
            // Exact execution reads below distinguish terminal history from a Run
            // whose current activation is simply absent.
            run.set(rows().length === 0 && !observed.latestRunId ? 'idle' : 'loading');
          }
        }
        compacting.set(observed.compacting);
        messagePrediction.source(
          observed.session.parentSessionId === null ? completedTurn : null,
          trigger,
          JSON.stringify(backend()),
        );
        runThrough = observed.through;
        executionRevision.set(executionRevision() + 1);
      }
      return observed;
    } finally {
      if (pendingObserve === pending) pendingObserve = null;
      settle();
    }
  };

  // Only a window already at its fence's tail follows newly appended text.
  // A recall window retains its native forward cursor instead of reading the gap.
  const follow = (): Promise<void> => {
    followAgain = true;
    if (followTask) return followTask;
    const owner = historyWindow();
    if (!owner || !ownsWindow(owner.identity)) return Promise.resolve();
    const stream = subscription;
    const task = (async () => {
      let previousThrough: number | null = null;
      let nextThrough: number | null = null;
      let metadataChanged = false;
      do {
        followAgain = false;
        const fence = latestKnown;
        const refresh = refreshFrom;
        refreshFrom = null;
        const currentWindow = historyWindow();
        if (currentWindow?.after === null) {
          if (previousThrough === null) previousThrough = currentWindow.through;
          const tail = historyFollowTail(rows(), owner.view, bakaView() !== 'ordinary');
          const changedRows = [...executorTextChanges].flatMap((id) => {
            const row = historyRows().byMessage.get(id);
            return row && row !== tail && row.position?.kind === 'live' ? [row] : [];
          });
          executorTextChanges.clear();
          const windowStart =
            currentWindow.before && rows()[0] ? rootEventSequence(rows()[0]) : undefined;
          const snap = overlay.snapshot();
          const initial = historyFollowPosition(tail, snap.rows, snap.closedStarts, windowStart);
          const coveredFrom =
            initial.kind === 'start' ? 0 : initial.kind === 'event' ? initial.sequence : undefined;
          const chunks: AgentHistoryChunk[] = [];
          // A native message can keep streaming after another row has taken the tail.
          for (const row of changedRows) {
            let position = historyFollowPosition(row, []);
            for (;;) {
              const page = await history(fence, position);
              if (!ownsWindow(owner.identity)) return;
              const matching = page.chunks.filter(
                (chunk) =>
                  sameHistoryRow(chunk.position, row.position!) && chunk.field === row.field,
              );
              chunks.push(...matching);
              if (page.after === null || matching.length !== page.chunks.length) break;
              position = { kind: 'after', cursor: page.after };
            }
          }
          const thoughtCursor: HistoryCursor | undefined =
            owner.view === 'chat' && initial.kind === 'after' && tail?.work?.lastThought
              ? {
                  position: tail.work.lastThought.position,
                  field: 'thinking',
                  offset: tail.work.lastThought.offset,
                }
              : undefined;
          const workThrough =
            owner.view === 'chat' &&
            initial.kind === 'after' &&
            tail?.work &&
            tail.metadataThrough != null
              ? tail.metadataThrough
              : undefined;
          let tailThought: ConversationHistoryPage['tailThought'] = null;
          let checkedThrough: number | null = null;
          let position = initial;
          for (;;) {
            const page = await history(
              fence,
              position,
              owner.view,
              position === initial ? thoughtCursor : undefined,
              position === initial ? workThrough : undefined,
            );
            if (!ownsWindow(owner.identity)) return;
            if (position === initial && workThrough !== undefined) checkedThrough = page.through;
            chunks.push(...page.chunks);
            if (page.tailThought) tailThought = page.tailThought;
            if (page.after === null) break;
            position = { kind: 'after', cursor: page.after };
          }
          batch(() => {
            historyWindow.set({ ...historyWindow()!, through: fence, after: null });
            publishHistory(chunks, fence, false, coveredFrom, windowStart);
            const advanceCheckedTail = checkedThrough !== null && chunks.length === 0;
            if (tail?.work && (tailThought || advanceCheckedTail)) {
              const current = historyRows();
              const target = current.byKey.get(tail.key);
              if (target) {
                let next = tailThought ? applyWorkTailThought(target, tailThought) : target;
                if (advanceCheckedTail) next = advanceWorkMetadataThrough(next, checkedThrough!);
                if (next !== target) {
                  current.put([next]);
                  historyRows.set(current);
                }
              }
            }
          });
          nextThrough = fence;
          toolSettlements.prune(fence, true);
          if (reconcilePendingOnTail) {
            reconcilePendingOnTail = false;
            toolSettlements.reconcilePending(historyRows().pendingTools, fence);
          }
          // Refresh only calls that remain unsettled after tail follow (e.g. an already-expanded
          // earlier work group whose tool returned after a later assistant message closed it).
          const staleTools = toolSettlements.takeStalePending(historyRows().pendingTools, fence);
          if (staleTools.length) {
            const refreshed: AgentHistoryChunk[] = [];
            await Promise.all(
              staleTools.map(async (row) => {
                const page = await history(fence, {
                  kind: 'row',
                  position: row.position!,
                  field: row.field as 'body' | 'thinking',
                });
                if (!ownsWindow(owner.identity)) return;
                refreshed.push(
                  ...page.chunks.filter(
                    (chunk) =>
                      sameHistoryRow(chunk.position, row.position!) && chunk.field === row.field,
                  ),
                );
              }),
            );
            if (!ownsWindow(owner.identity)) return;
            if (refreshed.length) publishHistory(refreshed, fence);
          }
        }
        const last = rows().at(-1);
        if (refresh !== null && last?.position) {
          let cursor: HistoryPosition = {
            kind: 'row',
            position: refresh.position,
            field: refresh.field as 'body' | 'thinking',
          };
          try {
            for (;;) {
              const page = await history(fence, cursor, owner.view);
              if (!ownsWindow(owner.identity)) return;
              if (publishMetadata(page.chunks, page.through)) metadataChanged = true;
              // Metadata beyond the loaded viewport grants no reason to fetch
              // the rest of an anchored history window.
              if (
                page.after === null ||
                page.chunks.some((chunk) => {
                  const order = compareHistoryOrder(chunk.order, last.order!);
                  return (
                    order > 0 ||
                    (order === 0 && (chunk.field === 'body' || last.field === 'thinking'))
                  );
                })
              )
                break;
              cursor = { kind: 'after', cursor: page.after };
            }
          } catch (reason) {
            requestMetadata(refresh);
            throw reason;
          }
        }
      } while (ownsWindow(owner.identity) && followAgain);
      if (stream !== null && subscription === stream) {
        transcriptRecovery.noteHistoryFollow({ previousThrough, nextThrough, metadataChanged });
      }
    })()
      .catch((reason) => {
        if (!ownsWindow(owner.identity)) return;
        followAgain = false;
        if (stream !== null && subscription === stream) {
          readFailure = { stream, reason };
          transcriptStatus.set({ kind: 'closing' });
          void stream.close().catch(report);
        }
        throw reason;
      })
      .finally(() => {
        if (followTask !== task) return;
        followTask = null;
        if (alive && followAgain) void follow().catch(report);
      });
    followTask = task;
    return task;
  };

  const deliver = (
    page: any,
    streamProgress: WatchStreamProgressTracker,
  ): { advanced: boolean; changed: boolean } => {
    if (page.kind === 'queue') {
      if (page.queue.revision >= (queued()?.revision ?? -1)) queued.set(page.queue);
      return { advanced: streamProgress.noteQueue(page.queue.revision), changed: false };
    }
    if (page.kind === 'interactions') {
      interactionsFromStream = true;
      if (page.pending.revision >= interactions().revision) interactions.set(page.pending);
      return { advanced: streamProgress.noteInteractions(page.pending.revision), changed: false };
    }
    if (page.kind === 'preview') {
      const nextKey =
        page.page.kind === 'cut'
          ? `${page.page.hostEpoch}/${page.page.runId}/${page.page.stepId}/${page.page.attemptId}:${page.page.revision}`
          : null;
      overlay.page(page.page);
      publishOverlay();
      return { advanced: streamProgress.notePreview(nextKey), changed: false };
    }
    if (page.kind !== 'events') return { advanced: false, changed: false };
    latestKnown = Math.max(latestKnown, page.through);
    let changed = false;
    let advanced = false;
    for (const event of page.events) {
      if (event.sequence <= watchLast) continue;
      advanced = true;
      const fact = event.fact;
      overlay.event(event);
      switch (fact.kind) {
        case 'opened':
          if (event.sequence > runThrough) {
            const nextBackend = nextRunBackendOnOpened({
              currentRunId: runId(),
              currentRunBackend: runBackend(),
              openedRunId: event.runId,
              openedBackend: fact.backend ?? null,
            });
            predictionTriggerTurn = null;
            lastCompletedTurn.set(null);
            messagePrediction.source(null, 'live');
            run.set('admitted');
            latestRunId.set(event.runId);
            runId.set(event.runId);
            runBackend.set(nextBackend);
            runTurn.set(event.turnId);
            requestMetadata(
              rows().find((row) => row.position?.kind === 'live' && row.turnId === event.turnId),
            );
            void observe().catch(report);
            runThrough = event.sequence;
          }
          changed = true;
          break;
        case 'delta':
          break;
        case 'part_committed':
          changed = true;
          break;
        case 'step_ended':
        case 'transport_fallback':
        case 'stop_requested':
          void observe().catch(report);
          changed = true;
          break;
        case 'ended':
          requestMetadata(
            rows().find((row) => row.position?.kind === 'live' && row.turnId === event.turnId),
          );
          if (event.sequence > runThrough && event.runId === runId()) {
            const completedTurn = fact.failed ? null : event.turnId;
            predictionTriggerTurn = completedTurn;
            lastCompletedTurn.set(completedTurn);
            run.set('loading');
            latestRunId.set(event.runId);
            if (settledNoBackendRunId === event.runId) settledNoBackendRunId = null;
            runId.set(null);
            runBackend.set(null);
            compacting.set(null);
            runTurn.set(null);
            stoppingRun.set(null);
            void observe().catch(report);
            runThrough = event.sequence;
          }
          changed = true;
          break;
        case 'tool_input_ready':
        case 'tool_dispatched':
        case 'executor_tool_start':
          changed = true;
          break;
        case 'tool_rejected':
        case 'tool_settled':
        case 'provider_tool_result':
        case 'executor_tool_result': {
          const currentWindow = historyWindow();
          toolSettlements.recordSettlement(
            fact.toolUseId,
            event.sequence,
            historyRows().pendingTools,
            currentWindow?.through,
            currentWindow?.after === null,
          );
          changed = true;
          break;
        }
        case 'executor_text_changed': {
          const id = `${fact.messageId}/${fact.thinking ? 'thinking' : 'body'}`;
          if (atHistoryTail() || historyRows().byMessage.has(id)) executorTextChanges.add(id);
          changed = true;
          break;
        }
        case 'transcript_changed':
          void observe().catch(report);
          changed = true;
          break;
      }
    }
    publishOverlay();
    watchLast = Math.max(watchLast, page.nextAfter);
    if (changed) void follow().catch(report);
    return { advanced, changed };
  };

  const rowAnchor = (
    row: Row | undefined,
  ): { position: HistoryRowAddress; field: HistoryField } | null =>
    row?.position
      ? { position: row.position, field: row.field === 'thinking' ? 'thinking' : 'body' }
      : null;
  const turnAnchor = (
    turnKey: string,
  ): { position: HistoryRowAddress; field: HistoryField } | null => {
    const turnRows = historyRows().byTurn.get(turnKey);
    if (!turnRows?.length) return null;
    const body = turnRows.find((row) => row.position && row.field === 'body');
    return rowAnchor(body ?? turnRows.find((row) => row.position));
  };
  const entryAnchor = (
    entry: DisplayEntry | undefined,
  ): { position: HistoryRowAddress; field: HistoryField } | null => {
    if (!entry) return null;
    switch (entry.kind) {
      case 'row': {
        const direct = rowAnchor(currentRow(entry.rowId));
        if (direct) return direct;
        for (const id of entry.citationRowIds ?? []) {
          const found = rowAnchor(currentRow(id));
          if (found) return found;
        }
        return entry.turnKey ? turnAnchor(entry.turnKey) : null;
      }
      case 'process': {
        let fallback: { position: HistoryRowAddress; field: HistoryField } | null = null;
        for (const id of entry.group.rowIds) {
          const candidate = rowAnchor(currentRow(id));
          if (!candidate) continue;
          if (candidate.field === 'body') return candidate;
          fallback ??= candidate;
        }
        return fallback ?? turnAnchor(entry.group.turnKey);
      }
      case 'sources': {
        for (const id of entry.citationRowIds ?? []) {
          const found = rowAnchor(currentRow(id));
          if (found) return found;
        }
        return null;
      }
      case 'summary':
      case 'quietTurn':
      case 'trajectory-turn':
      case 'trajectory-request':
        return turnAnchor(entry.turnKey);
      case 'quietSummary':
        return turnAnchor(
          entry.followedByBakaTurnId ?? entry.turnKeys.at(-1) ?? entry.turnKeys[0]!,
        );
      case 'trajectory-record':
        return (
          rowAnchor(currentRow(entry.rowId)) ?? (entry.turnKey ? turnAnchor(entry.turnKey) : null)
        );
      case 'baka':
      case 'bakaNote':
        return turnAnchor(entry.turnId);
      case 'call':
      case 'bakaWorking':
        return null;
    }
  };
  const entryMatchesAnchor = (entry: DisplayEntry, anchor: HistoryRowAddress): boolean => {
    const matchesRowId = (id: string) => {
      const pos = currentRow(id)?.position;
      return pos !== undefined && sameHistoryRow(pos, anchor);
    };
    switch (entry.kind) {
      case 'row':
        return matchesRowId(entry.rowId) || (entry.citationRowIds?.some(matchesRowId) ?? false);
      case 'process':
        return entry.group.rowIds.some(matchesRowId);
      case 'sources':
        return entry.citationRowIds?.some(matchesRowId) ?? false;
      case 'summary':
      case 'quietTurn':
      case 'trajectory-turn':
      case 'trajectory-request':
        return (
          historyRows()
            .byTurn.get(entry.turnKey)
            ?.some((row) => row.position !== undefined && sameHistoryRow(row.position, anchor)) ??
          false
        );
      case 'quietSummary':
        return entry.turnKeys.some(
          (turnKey) =>
            historyRows()
              .byTurn.get(turnKey)
              ?.some((row) => row.position !== undefined && sameHistoryRow(row.position, anchor)) ??
            false,
        );
      case 'trajectory-record':
        return matchesRowId(entry.rowId);
      case 'baka':
      case 'bakaNote':
        return (
          historyRows()
            .byTurn.get(entry.turnId)
            ?.some((row) => row.position !== undefined && sameHistoryRow(row.position, anchor)) ??
          false
        );
      case 'call':
      case 'bakaWorking':
        return false;
    }
  };
  const awayFromHistoryEnd = () =>
    !atHistoryTail() ||
    (historyFollowPaused() && historyEnd.maxOffset - historyEnd.offset > historyEndTolerance);
  const captureScrollPosition = async (): Promise<void> => {
    if (props.compact || !alive || !ready() || !initialScrollDone || pendingRestore !== null)
      return;
    cancelScrollSave();
    if (!historyLayoutMeasured && historyFollowPaused()) return;
    if (!awayFromHistoryEnd()) {
      clearSessionReadingPosition(sessionId);
      return;
    }
    if (!list) return;
    const measured = await list.measureScrollPosition().catch(() => null);
    if (!alive || !measured || !ready() || !initialScrollDone || pendingRestore !== null) return;
    if (!awayFromHistoryEnd()) {
      clearSessionReadingPosition(sessionId);
      return;
    }
    const keys = displayKeys();
    if (!keys.length) return;
    const clampedIndex = Math.max(0, Math.min(measured.index, keys.length - 1));
    const key = keys[clampedIndex]!;
    const entry = displayEntry(key);
    let anchor = entryAnchor(entry);
    if (!anchor) {
      for (let i = clampedIndex + 1; i < keys.length && !anchor; i++)
        anchor = entryAnchor(displayEntry(keys[i]!));
      for (let i = clampedIndex - 1; i >= 0 && !anchor; i--)
        anchor = entryAnchor(displayEntry(keys[i]!));
    }
    if (!anchor) return;
    saveSessionReadingPosition(sessionId, {
      kind: 'conversation',
      reading: reading(),
      anchor,
      entryKey: key,
      turnKey: entryTurn(key),
      offset: measured.offset,
      fragmentOffset: entryFragmentOffset(entry),
      nearTail: atHistoryTail() && keys.length - clampedIndex <= 8,
    });
  };
  const entryFragmentOffset = (entry: DisplayEntry | undefined): number => {
    if (!entry) return 0;
    if (entry.kind === 'row' || entry.kind === 'trajectory-record') {
      return currentRow(entry.rowId)?.fragments?.[0]?.offset ?? 0;
    }
    return 0;
  };
  effect(() => {
    if (!props.visible()) cancelScrollSave();
  });
  const scheduleScrollSave = () => {
    if (
      props.compact ||
      !alive ||
      !props.visible() ||
      !ready() ||
      !initialScrollDone ||
      pendingRestore !== null
    )
      return;
    if (!awayFromHistoryEnd()) {
      cancelScrollSave();
      clearSessionReadingPosition(sessionId);
      return;
    }
    clearTimeout(scrollSaveTimer);
    scrollSaveTimer = setTimeout(() => {
      scrollSaveTimer = undefined;
      if (untracked(props.visible)) void captureScrollPosition();
    }, 150);
  };
  const applyRestoredTarget = (resolved: { index: number; offset: number }) => {
    pendingRestore = null;
    markInitialScrollDone();
    historyScrollInput = 'idle';
    historyFollowPaused.set(true);
    list?.scrollToIndex({
      index: resolved.index,
      viewPosition: 0,
      viewOffset: -resolved.offset,
      animated: false,
    });
    fillReadingViewport();
  };
  const resolveRestoredIndex = (
    saved: ConversationReadingPosition,
    options?: { allowTurnFallback?: boolean },
  ) => {
    const keys = displayKeys();
    return resolveConversationRestoreTarget(
      saved,
      {
        indexOfEntryKey: (entryKey) => keys.indexOf(entryKey),
        fragmentOffsetAt: (index) => entryFragmentOffset(displayEntry(keys[index]!)),
        indexOfAnchor: (position) =>
          keys.findIndex((key) => {
            const entry = displayEntry(key);
            return entry !== undefined && entryMatchesAnchor(entry, position);
          }),
        indexOfTurnKey: (turnKey) => keys.findIndex((key) => entryTurn(key) === turnKey),
      },
      options,
    );
  };
  const finishInitialScroll = async (opened: boolean, fallbackThrough: number | null = null) => {
    if (!opened || !alive || navigation() !== null || historyDestination.explicit) {
      if (navigation() !== null || historyDestination.explicit) cancelPendingRestore();
      return;
    }
    const target = pendingRestore;
    if (!target) {
      list?.scrollToEnd({ animated: false });
      markInitialScrollDone();
      return;
    }
    await baka.whenIdentified;
    if (!alive || pendingRestore !== target || navigation() !== null || historyDestination.explicit)
      return;
    if (hasMissingAssistantPrefix() && historyWindow()?.before != null) {
      const keys = displayKeys();
      if (
        needsPrefixFillForRestore(
          target,
          {
            indexOfEntryKey: (entryKey) => keys.indexOf(entryKey),
            fragmentOffsetAt: (index) => entryFragmentOffset(displayEntry(keys[index]!)),
          },
          true,
        )
      ) {
        await fillMissingAssistantPrefixes({ force: true });
        if (
          !alive ||
          pendingRestore !== target ||
          navigation() !== null ||
          historyDestination.explicit
        )
          return;
      }
    }
    const onTailPage = historyDestination.position.kind === 'tail';
    const direct = resolveRestoredIndex(target, { allowTurnFallback: !onTailPage });
    if (direct) {
      applyRestoredTarget(direct);
      return;
    }
    if (onTailPage) {
      const through = latestKnown || fallbackThrough || historyWindow()?.through || null;
      if (through !== null) {
        const rowPosition: HistoryPosition = {
          kind: 'row',
          position: target.anchor.position,
          field: target.anchor.field,
        };
        historyDestination = { position: rowPosition, explicit: false, failed: false };
        let reopened = false;
        try {
          reopened = await resetHistory(
            rowPosition,
            through,
            undefined,
            () =>
              alive &&
              pendingRestore === target &&
              navigation() === null &&
              !historyDestination.explicit,
          );
        } catch (reason) {
          if (
            !alive ||
            pendingRestore !== target ||
            navigation() !== null ||
            historyDestination.explicit
          )
            return;
          if (!isMissingHistoryAnchorError(reason)) {
            historyDestination = { position: { kind: 'tail' }, explicit: false, failed: false };
            throw reason;
          }
          reopened = false;
        }
        if (
          !alive ||
          pendingRestore !== target ||
          navigation() !== null ||
          historyDestination.explicit
        )
          return;
        if (reopened) {
          const resolved = resolveRestoredIndex(target, { allowTurnFallback: true });
          if (resolved) {
            applyRestoredTarget(resolved);
            return;
          }
        }
      }
    }
    clearSessionReadingPosition(sessionId);
    cancelPendingRestore();
    historyDestination = { position: { kind: 'tail' }, explicit: false, failed: false };
    if (!atHistoryTail()) {
      const tailOpened = await resetHistory(
        { kind: 'tail' },
        latestKnown || fallbackThrough || null,
        undefined,
        () => alive && navigation() === null && !historyDestination.explicit,
      ).catch(() => false);
      if (!tailOpened || !alive || navigation() !== null || historyDestination.explicit) return;
    }
    markInitialScrollDone();
    resumeHistoryFollowing(false);
  };

  const openTranscript = async (recoveryRun: TranscriptRecoveryRun) => {
    if (followTask) await followTask.catch(() => {});
    if (!alive) return;
    // A turn may have ended while its watch was offline. Earlier accepted
    // fragments need the same completion metadata refresh as an ended event.
    const previousTurn = runTurn();
    if (previousTurn !== null)
      requestMetadata(
        rows().find((row) => row.position?.kind === 'live' && row.turnId === previousTurn),
      );
    const hydrateTailFromCache = (
      view: HistoryListView,
      finalizeTailScroll: boolean,
    ): number | null => {
      const cachedTail = props.historyCache?.get(sessionId, view) ?? null;
      if (cachedTail === null) return null;
      const identity = {};
      historyIdentity = identity;
      latestKnown = Math.max(latestKnown, cachedTail.through);
      batch(() => {
        deferOlderUntilScroll = false;
        historyRows.set(new HistoryRows());
        toolSettlements.clear();
        reconcilePendingOnTail = false;
        turnPages.clear();
        stepWindows.clear();
        historyWindow.set({
          identity,
          view,
          through: cachedTail.through,
          before: cachedTail.before,
          after: cachedTail.after,
        });
        publishHistory(
          cachedTail.chunks,
          cachedTail.through,
          false,
          cachedTail.after === null && cachedTail.before === null ? 0 : undefined,
        );
        if (!liveMotion.isHydrated()) {
          liveMotion.seed(historyRows().byId.keys());
          liveMotion.seed(liveRows().byId.keys());
          liveMotion.seed(shownPending().map(stableRowId));
          liveMotion.markHydrated();
        }
        ready.set(true);
        historyFollowPaused.set(false);
        innerReader.set(null);
      });
      syncBakaOutboxCoverage();
      if (finalizeTailScroll) markInitialScrollDone();
      if (cachedTail.before !== null && hasMissingAssistantPrefix()) {
        fillMissingAssistantPrefixes();
      }
      return cachedTail.through;
    };
    let swrThrough: number | null = null;
    let opening: Promise<void> | undefined;
    if (
      !ready() &&
      !historyDestination.explicit &&
      windowTask === null &&
      readingPositionKnown &&
      peekedRestore === null
    ) {
      swrThrough = hydrateTailFromCache(chatHistoryView(), true);
    }
    if (!ready() && !historyDestination.explicit && windowTask === null) {
      if (!props.compact && !initialScrollDone && pendingRestore === null) {
        const saved = await loadConversationReadingPosition(sessionId);
        if (!alive) return;
        if (
          saved &&
          !ready() &&
          !historyDestination.explicit &&
          windowTask === null &&
          navigation() === null &&
          !initialScrollDone
        ) {
          if (saved.reading === 'trajectory' && reading() !== 'trajectory') {
            reading.set('trajectory');
          }
          pendingRestore = saved;
          historyDestination = saved.nearTail
            ? { position: { kind: 'tail' }, explicit: false, failed: false }
            : {
                position: {
                  kind: 'row',
                  position: saved.anchor.position,
                  field: saved.anchor.field,
                },
                explicit: false,
                failed: false,
              };
        }
      }
      // Position::Row requires a non-null through fence; only tail opens in parallel with observe().
      if (
        !ready() &&
        !historyDestination.explicit &&
        windowTask === null &&
        historyDestination.position.kind === 'tail'
      ) {
        const hasPendingRestore = pendingRestore !== null;
        swrThrough = hydrateTailFromCache(chatHistoryView(), !hasPendingRestore);
        if (swrThrough !== null) {
          if (hasPendingRestore) {
            opening = finishInitialScroll(true);
          } else {
            list?.scrollToEnd({ animated: false });
          }
        } else {
          historyDestination.failed = false;
          opening = resetHistory(historyDestination.position, null).then((opened) =>
            finishInitialScroll(opened),
          );
        }
      }
    }
    const [observed] = await Promise.all([observe(), opening]);
    if (!alive) return;
    if (
      swrThrough !== null &&
      observed.through < swrThrough &&
      !historyDestination.explicit &&
      navigation() === null
    ) {
      props.historyCache?.invalidate(sessionId);
      const reset = await resetHistory({ kind: 'tail' }, observed.through);
      if (reset && alive) {
        if (pendingRestore !== null) await finishInitialScroll(true, observed.through);
        else list?.scrollToEnd({ animated: false });
      }
    }
    const tailThrough = atHistoryTail() ? historyWindow()?.through : undefined;
    const after = replayStartCursor(
      Math.min(tailThrough ?? observed.through, observed.through),
      observed.parts,
      observed.toolSeeds,
    );
    const stream = await host.subscribe('agent', 'watch', { sessionId, after });
    if (!alive) {
      await stream.close();
      return;
    }
    subscription = stream;
    watchLast = after;
    let failure: { reason: unknown } | null = null;
    try {
      // Recall may have opened its exact window before initial history arrived.
      while (windowTask !== null) await windowTask.catch(() => {});
      if (!alive) return;
      const preserveNavigationError = historyDestination.failed && pendingRestore === null;
      if (ready()) {
        if (pendingRestore !== null && !historyDestination.explicit && navigation() === null) {
          await finishInitialScroll(true, observed.through);
        }
        if (alive && (latestKnown > (historyWindow()?.through ?? -1) || refreshFrom !== null))
          await follow();
      } else {
        if (historyDestination.failed) {
          if (pendingRestore !== null && !historyDestination.explicit) {
            historyDestination = { ...historyDestination, failed: false };
          } else {
            historyDestination = { position: { kind: 'tail' }, explicit: false, failed: false };
          }
        }
        if (!historyDestination.explicit) {
          const savedDestination = historyDestination;
          const openingRow = savedDestination.position.kind === 'row' && pendingRestore !== null;
          let opened = false;
          try {
            opened = await resetHistory(savedDestination.position, observed.through);
          } catch (reason) {
            if (
              !openingRow ||
              !alive ||
              historyDestination.explicit ||
              !isMissingHistoryAnchorError(reason)
            )
              throw reason;
            historyDestination = { position: { kind: 'tail' }, explicit: false, failed: false };
            try {
              opened = await resetHistory(historyDestination.position, observed.through);
            } catch (tailError) {
              if (!historyDestination.explicit) {
                historyDestination = { ...savedDestination, failed: false };
              }
              throw tailError;
            }
            if (opened && alive && !historyDestination.explicit) resumeHistoryFollowing();
          }
          if (opened) {
            await finishInitialScroll(true, observed.through);
          }
        }
      }
      if (!alive) return;
      if (!preserveNavigationError && !historyDestination.failed) error.set('');
      transcriptStatus.set({ kind: 'live' });
      const streamProgress = createWatchStreamProgressTracker();
      // Replay from the older of the observed fence and the first visible page.
      for (;;) {
        const page = await stream.next();
        if (!alive) return;
        if (page === null)
          throw recoveryRun.retryBudget() === 'immediate'
            ? new Error('client subscription cancelled')
            : new UiError('Live updates ended.');
        let outcome = { advanced: false, changed: false };
        batch(() => {
          outcome = deliver(page, streamProgress);
        });
        recoveryRun.noteWatchPage(page.kind, outcome.advanced, outcome.changed);
      }
    } catch (reason) {
      failure = {
        reason: readFailure?.stream === stream ? readFailure.reason : reason,
      };
      throw failure.reason;
    } finally {
      if (alive) transcriptStatus.set({ kind: 'closing' });
      try {
        await stream.close();
      } catch (reason) {
        console.warn('Conversation observer cleanup failed:', reason);
      } finally {
        // This replaces only the read-only JS observer. Native Client retains
        // unconfirmed Request custody until the
        // original session close acknowledges cleanup. No mutation is replayed.
        if (subscription === stream) subscription = null;
        if (readFailure?.stream === stream) readFailure = null;
      }
    }
  };
  const transcriptRecovery = createTranscriptRecovery<UiText>({
    open: openTranscript,
    onStatus: (state) => {
      if (alive) transcriptStatus.set(state);
    },
    onDisconnect: () => {
      overlay.disconnect();
      publishOverlay();
    },
    onStart: () => {
      if (alive) error.set('');
    },
    onFailure: (message) => {
      if (alive) error.set(message);
    },
    isCancelled: isObservationCancelled,
    formatError: (reason) => errorText(reason, 'Could not load conversation history.'),
    endedMessage: () => ({ key: 'Live updates ended.' }),
    transientGraceMs: 400,
  });
  const startTranscript = () => transcriptRecovery.start();
  const retryTranscript = (owner: string) => {
    if (!alive || owner !== sessionId) return;
    transcriptRecovery.retry();
  };

  const extendHistory = (direction: 'before' | 'after'): Promise<boolean> => {
    const pending = direction === 'before' ? olderTask : newerTask;
    if (pending) return pending;
    const owner = historyWindow();
    const edge = owner?.[direction];
    if (!owner || !edge || !ownsWindow(owner.identity)) return Promise.resolve(false);
    const task = (async () => {
      let position: HistoryPosition = { kind: direction, cursor: edge };
      for (;;) {
        const page = await history(owner.through, position, owner.view);
        if (!ownsWindow(owner.identity)) return false;
        const current = historyWindow()!;
        if (page.chunks.length || page[direction] === null) {
          batch(() => {
            historyWindow.set({ ...current, [direction]: page[direction] });
            publishHistory(page.chunks, page.through, direction === 'before');
          });
          if (direction === 'before') syncBakaOutboxCoverage();
          if (historyWindow()?.after === null && latestKnown > page.through) {
            if (direction === 'after' && page.after === null) reconcilePendingOnTail = true;
            void follow().catch(report);
          }
          return true;
        }
        position = { kind: direction, cursor: page[direction]! };
      }
    })()
      .catch((reason) => {
        if (ownsWindow(owner.identity)) report(reason);
        return false;
      })
      .finally(() => {
        if (direction === 'before' && olderTask === task) olderTask = null;
        if (direction === 'after' && newerTask === task) newerTask = null;
      });
    if (direction === 'before') olderTask = task;
    else newerTask = task;
    return task;
  };
  const loadOlder = () => extendHistory('before');
  const loadNewer = () => extendHistory('after');
  const hydrateHistoryRowTail = async (
    targetPosition: HistoryRowAddress,
    targetField: 'body' | 'thinking',
    isCurrent: () => boolean,
  ): Promise<boolean> => {
    if (newerTask) {
      const settled = await newerTask;
      if (!settled || !isCurrent()) return false;
      const afterWait = historyRows().byKey.get(historyRowKey(targetPosition, targetField));
      if (!afterWait || afterWait.work || hasCompleteBody(afterWait)) return true;
    }
    const owner = historyWindow();
    const edge = owner?.after;
    if (!owner || !edge || !ownsWindow(owner.identity)) return true;
    const task = (async () => {
      const result = await collectHydratedRowTailPages({
        initialCursor: edge,
        initialThrough: owner.through,
        targetPosition,
        targetField,
        maxBytes: MAX_LARGE_ROW_HYDRATE_BYTES,
        isCurrent: () => isCurrent() && ownsWindow(owner.identity),
        sameRow: sameHistoryRow,
        fetchPage: (cursor) => history(owner.through, { kind: 'after', cursor }, owner.view),
      });
      if (result.kind !== 'ok' || !ownsWindow(owner.identity) || !isCurrent()) return false;
      if (result.pagesFetched === 0) return true;
      const current = historyWindow()!;
      batch(() => {
        historyWindow.set({ ...current, after: result.after });
        publishHistory(result.chunks, result.through, false);
      });
      if (historyWindow()?.after === null && latestKnown > result.through) {
        if (result.after === null) reconcilePendingOnTail = true;
        void follow().catch(report);
      }
      return true;
    })()
      .catch((reason) => {
        if (ownsWindow(owner.identity)) report(reason);
        return false;
      })
      .finally(() => {
        if (newerTask === task) newerTask = null;
      });
    newerTask = task;
    return task;
  };
  const pagingOwner = (edge: 'before' | 'after') => {
    const owner = historyWindow();
    // A side question's card hides inherited snapshot turns; stop paging back
    // once the loaded window already reaches the snapshot boundary.
    if (edge === 'before' && props.side && historyRows().ordered[0]?.position?.kind !== 'live')
      return null;
    const direction = props.compact
      ? 'before'
      : (historyDirection ?? historyEnd.fillEdge(Boolean(owner?.after)));
    return edge === direction &&
      (edge !== 'before' || !deferOlderUntilScroll) &&
      owner?.[edge] &&
      ownsWindow(owner.identity) &&
      props.visible() &&
      navigation() === null &&
      pendingRestore === null
      ? owner.identity
      : null;
  };
  const nearHistoryStart = () =>
    historyEnd.offset <= readingSize().height * HISTORY_LOOKAHEAD_VIEWPORTS;
  const olderHistory = createHistoryPrefetch({
    owner: () => pagingOwner('before'),
    nearEdge: nearHistoryStart,
    loadPage: loadOlder,
  });
  const prefetchOlder = () => void olderHistory().catch(report);
  const nearHistoryEnd = () =>
    historyEnd.maxOffset - historyEnd.offset <= readingSize().height * HISTORY_LOOKAHEAD_VIEWPORTS;
  const newerHistory = createHistoryPrefetch({
    owner: () => pagingOwner('after'),
    nearEdge: nearHistoryEnd,
    loadPage: loadNewer,
  });
  const prefetchNewer = () => void newerHistory().catch(report);
  const fillReadingViewport = () => {
    if (historyDirection !== null) return;
    if (pagingOwner('after')) prefetchNewer();
    else if (pagingOwner('before')) prefetchOlder();
  };
  let cancelAssetJump = () => {};
  const cancelNavigation = (turnId = navigatingTurn()) => {
    if (!alive || turnId !== navigatingTurn()) return;
    pendingBakaReplyRefine = null;
    clearTimeout(bakaReplyRefineTimer);
    bakaReplyJumpSeq += 1;
    cancelAssetJump();
    navigation.set(null);
    if (windowTask !== null && historyWindow() !== null) {
      // A user scroll/focus change also revokes a pending replacement page.
      // Preserve the displayed window, never revive its earlier requests.
      historyIdentity = {};
      const current = historyWindow();
      if (current) historyWindow.set({ ...current, identity: historyIdentity });
      windowTask = null;
      windowTaskView = null;
      olderTask = null;
      newerTask = null;
      followTask = null;
      followAgain = false;
    }
  };
  const navigateStart = async () => {
    if (!alive) return;
    cancelNavigation();
    returnJumpTarget.set(null);
    cancelPendingRestore();
    cancelPlacing();
    const target: HistoryNavigation = { kind: 'start' };
    historyDestination = {
      position: { kind: 'start' },
      explicit: true,
      failed: false,
    };
    navigation.set(target);
    try {
      if (!(await resetHistory({ kind: 'start' }, null, undefined, () => navigation() === target)))
        return;
      if (navigation() === target)
        list?.scrollToIndex({
          index: 0,
          viewPosition: 0,
          viewOffset: historyInset(),
          animated: false,
        });
    } finally {
      if (navigation() === target) navigation.set(null);
    }
  };
  const revealRow = (row: Row) => {
    const id = stableRowId(row);
    const isBakaChat = bakaView() !== 'ordinary';
    const revealInTrajectory = () => {
      const previous = reading();
      innerReader.set(null);
      reading.set('trajectory');
      const key = trajectoryRecordKey(id);
      if (!trajectoryByKey().has(key)) {
        reading.set(previous);
        throw new UiError('The original message is not available in this conversation.');
      }
      jumpTrajectoryEntry(key);
    };
    if (isBakaChat && bakaChatHidesRow(row)) {
      revealInTrajectory();
      return null;
    }
    const rowTurn = historyTurnKey(row);
    if (
      rowTurn !== undefined &&
      row.role !== 'compaction' &&
      chatTurnVisibility(historyRows().byTurn.get(rowTurn) ?? [row]) === 'room' &&
      (!isBakaChat || baka.forTurn(rowTurn).length === 0)
    ) {
      revealInTrajectory();
      return null;
    }
    reading.set('chat');
    if (rowTurn !== undefined) {
      const turn = projectedTurn(rowTurn);
      if (turn) unfoldTurn(turn);
    }
    const entry = display().find((item) =>
      item.kind === 'row'
        ? item.rowId === id || item.citationRowIds?.includes(id) === true
        : item.kind === 'sources'
          ? item.citationRowIds?.includes(id) === true
          : item.kind === 'process' &&
            item.group.members.some((member) => member.kind === 'row' && member.rowId === id),
    );
    if (!entry) throw new UiError('The original message is not available in this conversation.');
    if (entry.kind === 'process') {
      // A hidden script opens its group from the top.
      const index = Math.max(0, entry.group.rowIds.indexOf(id));
      const state = groupState(entry.key);
      state.following.set(false);
      state.opening = undefined;
      state.revealRow = entry.group.rowIds[index];
      state.open.set(true);
      state.requestFocus = true;
      innerReader.set(entry.key);
      if (state.list) {
        state.list.scrollToIndex({
          index,
          viewPosition: 0,
          animated: false,
        });
        state.list.focus();
        state.revealRow = undefined;
        state.requestFocus = false;
      }
    } else {
      innerReader.set(null);
      list?.focus();
    }
    historyFollowPaused.set(true);
    list?.scrollToIndex({
      index: displayKeys().indexOf(entry.key),
      viewPosition: 0,
      viewOffset: historyInset(),
      animated: false,
    });
    return entry.key;
  };
  const reveal = async (anchor: RecallAnchor, current: () => boolean) => {
    if (!alive) throw new UiError('This conversation is closed.');
    if (!current()) throw new UiError('History navigation was cancelled.');
    cancelNavigation();
    returnJumpTarget.set(null);
    cancelPendingRestore();
    cancelPlacing();
    const target: HistoryNavigation = { kind: 'message', anchor };
    const destination = {
      position: {
        kind: 'row' as const,
        position: anchor.position,
        field: 'body' as const,
      },
      explicit: true,
      failed: false,
    };
    historyDestination = destination;
    navigation.set(target);
    try {
      let resolvedAnchor: HistoryRowAddress | undefined;
      const [opened] = await Promise.all([
        resetHistory(
          { kind: 'row', position: anchor.position, field: 'body' },
          anchor.through,
          (page) => {
            resolvedAnchor = page.resolvedAnchor ?? undefined;
            const matches = resolvedAnchor
              ? (chunk: ConversationHistoryPage['chunks'][number]) =>
                  chunk.field === 'body' &&
                  chunk.offset === 0 &&
                  sameHistoryRow(chunk.position, resolvedAnchor!)
              : (chunk: ConversationHistoryPage['chunks'][number]) =>
                  chunk.messageId === anchor.messageId &&
                  chunk.field === 'body' &&
                  chunk.offset === 0 &&
                  sameHistoryRow(chunk.position, anchor.position);
            if (!page.chunks.some(matches))
              throw new UiError('The original message could not be verified.');
          },
          () => navigation() === target && current(),
          'conversation',
        ),
        baka.whenIdentified,
      ]);
      if (!opened || !alive || navigation() !== target || !current())
        throw new UiError('History navigation was cancelled.');
      const row = rows().find((candidate) =>
        resolvedAnchor
          ? candidate.field === 'body' &&
            candidate.position &&
            sameHistoryRow(candidate.position, resolvedAnchor)
          : candidate.messageId === anchor.messageId &&
            candidate.field === 'body' &&
            candidate.position &&
            sameHistoryRow(candidate.position, anchor.position),
      );
      if (!row) throw new UiError('The original message is no longer available.');
      if (!current()) throw new UiError('History navigation was cancelled.');
      const revealedEntryKey = revealRow(row);
      const recallQuery = anchor.query?.trim() || anchor.terms?.join(' ').trim() || '';
      if (revealedEntryKey && recallQuery) {
        find.openFind({
          initialQuery: recallQuery,
          mode: 'terms',
          terms: anchor.terms,
          preferredEntryKey: revealedEntryKey,
          preferredRowId: stableRowId(row),
          focusInput: false,
        });
      }
    } catch (reason) {
      if (historyDestination === destination) destination.failed = true;
      if (alive && current() && navigation() === target) report(reason);
      throw reason;
    } finally {
      if (navigation() === target) navigation.set(null);
    }
  };
  const loadedReply = (position: HistoryRowAddress) =>
    historyRows().byKey.get(historyRowKey(position, 'body'));
  const loadedAnchorKey = (item: TurnNavigationItem, reply?: HistoryRowAddress) => {
    if (reply) {
      const row = loadedReply(reply);
      if (!row || historyTurnKey(row) !== item.turnKey || row.fragments?.[0]?.offset) return null;
      const key = stableRowId(row);
      return displayEntry(key)?.kind === 'row' ? key : null;
    }
    return resolveLoadedNavigationAnchorKey({
      item,
      reading: reading(),
      bakaView: bakaView(),
      resolveTrajectoryKey: (turnKey) => {
        const key = trajectoryTurnKey(turnKey);
        return trajectoryByKey().has(key) ? key : null;
      },
      lookupDisplayEntry: displayEntry,
      lookupUserRowKey: (position) => {
        const row = historyRows().userRows.get(historyRowKey(position));
        return row ? stableRowId(row) : null;
      },
    });
  };
  const starredTurnTarget = () =>
    reading() === 'chat' && bakaView() === 'ordinary' ? 'reply' : 'turn';
  const navigateTurn = async (
    item: TurnNavigationItem,
    mode: 'select' | 'scrub' = 'select',
    chapter?: string,
    preferredAnchorKey?: string,
  ) => {
    if (!alive) return;
    const reply =
      starredTurnTarget() === 'reply' && !chapter && !preferredAnchorKey
        ? importantReplies.latest(item.turnKey)
        : undefined;
    const key = loadedAnchorKey(item, reply);
    if (mode === 'scrub' && (reading() !== 'chat' || key === null)) return;
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    turnToc.cancelPendingJump();
    if (key !== null && !chapter) {
      if (reading() === 'trajectory') jumpTrajectoryTurn(item.turnKey);
      else showAnchor(key, mode === 'select');
      return;
    }
    const target: HistoryNavigation = { kind: 'turn', item };
    const previousDestination = historyDestination;
    const star = reply ?? (item.anchor.kind === 'starred' ? item.anchor.position : undefined);
    const position = reply
      ? { kind: 'row' as const, position: reply, field: 'body' as const }
      : navigationHistoryPosition(item);
    historyDestination = {
      position,
      explicit: true,
      failed: false,
    };
    navigation.set(target);
    try {
      const isNavActive = () => alive && navigation() === target;
      const bakaLoad =
        bakaView() === 'baka' && item.bakaReply && baka.forTurn(item.turnKey).length === 0
          ? baka.ensureTurnLoaded(item.turnKey, { isActive: isNavActive })
          : null;
      if (
        !(await resetHistory(
          position,
          star?.kind === 'live' ? Math.max(latestKnown, star.sequence) : latestKnown,
          (page) => {
            if (!page.chunks.some((chunk) => historyTurnKey(chunk) === item.turnKey)) {
              if (star) throw new Error('agent_history_source_missing');
              throw new UiError('This turn is no longer available.');
            }
          },
          isNavActive,
        ))
      )
        return;
      if (bakaLoad) {
        await bakaLoad;
      } else if (bakaView() === 'baka' && baka.forTurn(item.turnKey).length === 0) {
        let targetStart: number | null = null;
        for (const row of historyRows().byTurn.get(item.turnKey) ?? []) {
          const start = rowStartTimestamp(row);
          if (start !== null && (targetStart === null || start < targetStart)) {
            targetStart = start;
          }
        }
        if (targetStart !== null) {
          await baka.ensureCoveredBefore(targetStart, { isActive: isNavActive });
        }
      }
      if (!isNavActive()) return;
      if (chapter) turnToc.jumpTo(chapter, item.turnKey);
      else if (reading() === 'trajectory') jumpTrajectoryTurn(item.turnKey);
      else {
        const key =
          preferredAnchorKey !== undefined && displayKeys().includes(preferredAnchorKey)
            ? preferredAnchorKey
            : loadedAnchorKey(item, reply);
        if (key !== null) showAnchor(key, true);
        else scrollToTurn(item.turnKey);
      }
    } catch (reason) {
      if (!star || !isMissingHistoryAnchorError(reason)) throw reason;
      if (!alive || navigation() !== target) return;
      historyDestination = previousDestination;
      await importantReplies.set(star, false);
    } finally {
      if (navigation() === target) navigation.set(null);
    }
  };
  const navigateAdjacentTurn = (direction: -1 | 1) => {
    const items = navigationItems();
    const selected = navigatingTurn() ?? visibleTurn();
    const active = items.findIndex((item) => item.turnKey === selected);
    const current = active < 0 ? (direction < 0 ? items.length : -1) : active;
    const index = current + direction;
    const item = items[index];
    if (item) void navigateTurn(item).catch(report);
  };
  effect(() => {
    props.onTurnNavActive?.(
      focused() && !props.compact && props.visible() && !hasOpenModalSurface() && ready(),
    );
  });
  cleanup(() => props.onTurnNavActive?.(false));
  const persistDraft = async (edit: ComposerDraftEdit) => {
    const saved = await saveDraft(client, draftRevision, edit);
    draftRevision = saved.revision;
    persistedDraftText = saved.text;
    draftWriteQueue.clear(host, sessionId);
    if (!alive) return;
    attachments.saved(edit);
  };
  const hasQueuedDraftWrite = () =>
    saveTask !== null || draftWriteQueue.hasPending(host, sessionId);
  const enqueuePendingDraft = (allowUnmounted = false) => {
    if (pendingDraft === null || savingFailed()) return;
    if (draftReloading() || saveTask !== null) return;
    if (!allowUnmounted && !alive) return;
    const edit = pendingDraft;
    pendingDraft = null;
    void draftWriteQueue.enqueue(host, sessionId, {
      baseRevision: draftRevision,
      baseText: persistedDraftText,
      edit,
      save: (revision, nextEdit) => saveDraft(client, revision, nextEdit),
      savedRevision: (saved) => saved.revision,
      savedText: (saved) => saved.text,
      onSaved: (saved, nextEdit) => {
        draftRevision = saved.revision;
        persistedDraftText = saved.text;
        if (!alive) return;
        attachments.saved(nextEdit);
      },
      onError: (reason) => {
        report(reason, 'Could not save the draft.');
      },
    });
  };
  // A slow disk retains one in-flight snapshot and one replaceable latest
  // edit, rather than one complete draft and Promise closure per keystroke.
  const startSave = () => {
    enqueuePendingDraft(false);
  };
  const flushDraft = () =>
    flushQueuedDraft<ComposerDraftEdit>({
      queue: draftWriteQueue,
      scope: host,
      sessionId,
      awaitReload: async () => {
        if (draftReloadTask) await draftReloadTask;
      },
      hasPendingLocal: () => pendingDraft !== null,
      hasDirectSave: () => saveTask !== null,
      startLocalSave: startSave,
      awaitDirectSave: async () => {
        if (saveTask) await saveTask;
      },
      restorePendingFromFailed: (retained) => {
        pendingDraft = retained;
      },
      isAlive: () => alive,
      isLocked: () => savingFailed(),
    });
  const flushDraftBackground = () => {
    if (!draftReady() || savingFailed()) return;
    enqueuePendingDraft(true);
  };
  const queueDraft = (edit: ComposerDraftEdit) => {
    if (holding) {
      heldDraft = edit;
      return;
    }
    const first = autoSend();
    if (first?.first) {
      const firstText = first.text;
      heldDraft = edit.text !== firstText ? edit : null;
      pendingDraft = { ...edit, text: firstText };
      startSave();
      return;
    }
    pendingDraft = edit;
    startSave();
  };
  const changeDraft = (text: string) => {
    if (!alive || !draftReady()) return;
    draft.set(text);
    queueDraft({ text, quotes: quotes(), ...attachments.snapshot() });
  };
  const canEditDraft = () => draftReady() && !savingFailed() && !savingForward();
  const quoteDraft = (quote: QuoteRef) => {
    if (!canEditDraft() || !quote.text.trim()) return false;
    const result = upsertDraftQuote(quotes(), quote, restoringQuotes);
    if (!result) {
      notice.set(tr('Too many quotes'));
      return false;
    }
    quotes.set(result.quotes);
    changeDraft(draft());
    props.focusComposer();
    return true;
  };
  const replyBakaMessage = (turnId: string, message: BakaTranscriptMessage): boolean => {
    if (!canEditDraft()) return false;
    const built = replyToBakaMessage(message, sessionId, tr('Baka'), Date.now());
    if (!built) return false;
    const replyQuote = built.sourceTurnId ? built : { ...built, sourceTurnId: turnId };
    const result = setDraftReplyQuote(quotes(), replyQuote, restoringQuotes);
    if (!result) {
      notice.set(tr('Too many quotes'));
      return false;
    }
    quotes.set(result.quotes);
    changeDraft(draft());
    props.focusComposer();
    return true;
  };
  const resolveUserReplyTarget = (messageId: string) => {
    const msgKey = `${messageId}/body`;
    const found =
      liveRows().byMessage.get(msgKey) ??
      historyRows().byMessage.get(msgKey) ??
      rows().find((row) => row.role === 'user' && row.messageId === messageId);
    if (!found) {
      return {
        label: tr('You'),
        excerpt: tr('Original message'),
        available: false,
      };
    }
    const textExcerpt = summarizeTextExcerpt(found.text);
    const attachmentFallback =
      found.attachments && found.attachments.length > 0
        ? found.attachments.length === 1
          ? `[${found.attachments[0]!.name}]`
          : `[${found.attachments[0]!.name} +${found.attachments.length - 1}]`
        : '';
    return {
      label: tr('You'),
      excerpt: textExcerpt || attachmentFallback || tr('Original message'),
      available: true,
    };
  };
  const findLoadedBakaSequence = (sequence: number): string | null => {
    for (const [turnId, list] of baka.turns()) {
      if (list.some((item) => item.sequence === sequence)) return turnId;
    }
    return null;
  };
  const captureReturnJumpTarget = async (): Promise<ReturnJumpTarget | null> => {
    if (!awayFromHistoryEnd() || !list) {
      return { wasAtTail: true, entryKey: null, offset: 0, anchor: null };
    }
    const measured = await list.measureScrollPosition().catch(() => null);
    const keys = displayKeys();
    if (!measured || keys.length === 0) {
      return null;
    }
    const clampedIndex = Math.max(0, Math.min(measured.index, keys.length - 1));
    const entryKey = keys[clampedIndex]!;
    let anchor = entryAnchor(displayEntry(entryKey));
    if (!anchor) {
      for (let i = clampedIndex + 1; i < keys.length && !anchor; i++)
        anchor = entryAnchor(displayEntry(keys[i]!));
      for (let i = clampedIndex - 1; i >= 0 && !anchor; i--)
        anchor = entryAnchor(displayEntry(keys[i]!));
    }
    return { wasAtTail: false, entryKey, offset: measured.offset, anchor };
  };
  const restoreReturnJumpTarget = async () => {
    const saved = returnJumpTarget();
    returnJumpTarget.set(null);
    if (!alive || !saved) return;
    cancelNavigation();
    if (saved.wasAtTail) {
      ownHandle.jumpLatest(null);
      return;
    }
    const keys = displayKeys();
    let idx = saved.entryKey ? keys.indexOf(saved.entryKey) : -1;
    if (idx < 0 && saved.anchor) {
      idx = keys.findIndex((key) => {
        const entry = displayEntry(key);
        return entry !== undefined && entryMatchesAnchor(entry, saved.anchor!.position);
      });
    }
    if (idx >= 0 && list) {
      historyScrollInput = 'idle';
      batch(() => {
        historyFollowPaused.set(true);
        innerReader.set(null);
      });
      list.scrollToIndex({
        index: idx,
        viewPosition: 0,
        viewOffset: -saved.offset,
        animated: !reduceMotion(),
      });
      return;
    }
    if (saved.anchor) {
      const jumpSeq = ++bakaReplyJumpSeq;
      const opened = await resetHistory(
        { kind: 'row', position: saved.anchor.position, field: saved.anchor.field },
        null,
        undefined,
        () => alive && jumpSeq === bakaReplyJumpSeq,
        'conversation',
      ).catch(() => false);
      if (!opened || !alive || jumpSeq !== bakaReplyJumpSeq) return;
      const nextKeys = displayKeys();
      let restoredIdx = saved.entryKey ? nextKeys.indexOf(saved.entryKey) : -1;
      if (restoredIdx < 0) {
        restoredIdx = nextKeys.findIndex((key) => {
          const entry = displayEntry(key);
          return entry !== undefined && entryMatchesAnchor(entry, saved.anchor!.position);
        });
      }
      if (restoredIdx >= 0 && list) {
        historyScrollInput = 'idle';
        batch(() => {
          historyFollowPaused.set(true);
          innerReader.set(null);
        });
        list.scrollToIndex({
          index: restoredIdx,
          viewPosition: 0,
          viewOffset: -saved.offset,
          animated: false,
        });
      }
    }
  };
  let previousReadingMode = reading();
  effect(() => {
    const currentReading = reading();
    if (currentReading !== previousReadingMode) {
      previousReadingMode = currentReading;
      returnJumpTarget.set(null);
    }
  });
  effect(() => {
    const saved = returnJumpTarget();
    if (saved?.wasAtTail && !awayFromLatest()) {
      returnJumpTarget.set(null);
    }
  });
  const findUserDisplayKey = (messageId: string): string | null => {
    const msgKey = `${messageId}/body`;
    const row =
      liveRows().byMessage.get(msgKey) ??
      historyRows().byMessage.get(msgKey) ??
      rows().find((item) => item.role === 'user' && item.messageId === messageId);
    if (!row) return null;
    const id = stableRowId(row);
    const keys = displayKeys();
    if (keys.includes(id)) return id;
    const entry = display().find(
      (item) => item.kind === 'row' && (item.rowId === id || item.key === id),
    );
    return entry ? entry.key : null;
  };
  const jumpToUserMessageById = async (messageId: string) => {
    if (!alive || !messageId) return;
    cancelNavigation();
    const jumpSeq = ++bakaReplyJumpSeq;
    const isActive = () => alive && jumpSeq === bakaReplyJumpSeq;
    const savedTarget = await captureReturnJumpTarget();
    if (!isActive()) return;
    let targetKey = findUserDisplayKey(messageId);
    while (!targetKey && isActive() && historyWindow()?.before) {
      const loaded = await loadOlder();
      if (!loaded) break;
      targetKey = findUserDisplayKey(messageId);
    }
    if (!isActive()) return;
    if (!targetKey || !showAnchor(targetKey, true)) {
      notice.set(tr('Original message is unavailable'));
      return;
    }
    returnJumpTarget.set(savedTarget);
  };
  const measureAndScrollBakaMessage = async (
    node: ViewRef,
    jumpSeq: number,
    fallbackAnchor: string | null,
  ): Promise<boolean> => {
    if (!alive || jumpSeq !== bakaReplyJumpSeq || !list) return false;
    const [viewportBounds, messageBounds] = await Promise.all([
      list.measure().catch(() => null),
      node.measure().catch(() => null),
    ]);
    if (!alive || jumpSeq !== bakaReplyJumpSeq || !list) return false;
    // Guard against recycled or unmeasured cells (zero height) pulling the viewport to the top.
    const validBounds =
      viewportBounds !== null &&
      messageBounds !== null &&
      viewportBounds.bounds.size.height > 0 &&
      messageBounds.bounds.size.height > 0 &&
      Number.isFinite(viewportBounds.pagePosition.y) &&
      Number.isFinite(messageBounds.pagePosition.y);
    const viewport = validBounds ? historyViewport(viewportBounds) : null;
    const offset =
      viewport && messageBounds
        ? computeChoiceScrollOffset({
            currentOffset: historyEnd.offset,
            maxOffset: historyLayoutMeasured ? historyEnd.maxOffset : null,
            viewportTop: viewport.top,
            viewportHeight: viewport.height,
            cardTop: messageBounds.pagePosition.y,
          })
        : null;
    if (offset !== null) {
      historyScrollInput = 'idle';
      batch(() => {
        historyFollowPaused.set(true);
        innerReader.set(null);
      });
      if (Math.abs(offset - historyEnd.offset) > 4) {
        list.scrollToOffset({ offset, animated: !reduceMotion() });
      }
      return true;
    }
    return fallbackAnchor !== null ? showAnchor(fallbackAnchor, false) : false;
  };
  const registerBakaMessageRef = (
    sequence: number,
    node: ViewRef | null,
    previous?: ViewRef | null,
  ) => {
    if (node) {
      bakaMessageNodes.set(sequence, node);
      if (untracked(unreadWorker)?.sequence === sequence) scheduleChoiceVisibilityMeasure();
      if (
        pendingBakaReplyRefine !== null &&
        pendingBakaReplyRefine.sequence === sequence &&
        pendingBakaReplyRefine.jumpSeq === bakaReplyJumpSeq
      ) {
        const refine = pendingBakaReplyRefine;
        pendingBakaReplyRefine = null;
        clearTimeout(bakaReplyRefineTimer);
        bakaReplyRefineTimer = setTimeout(() => {
          void measureAndScrollBakaMessage(node, refine.jumpSeq, null);
        }, 40);
      }
    } else if (!previous || bakaMessageNodes.get(sequence) === previous) {
      bakaMessageNodes.delete(sequence);
    }
  };
  const jumpToQuoteTarget = async (quote: QuoteRef | HistoryQuote) => {
    if (!alive) return;
    const sourceSessionId =
      'source' in quote ? quote.source?.sessionId : (quote as HistoryQuote).sourceSessionId;
    if (sourceSessionId && sourceSessionId !== sessionId) {
      notice.set(tr('Original message is unavailable'));
      return;
    }
    const sourceMessageId = quote.sourceMessageId;
    const seq = parseBakaMessageSequence(sourceMessageId);
    if (seq !== null) {
      cancelNavigation();
      const jumpSeq = ++bakaReplyJumpSeq;
      const isActive = () => alive && jumpSeq === bakaReplyJumpSeq;
      const savedTarget = await captureReturnJumpTarget();
      if (!isActive()) return;
      let targetTurnId = findLoadedBakaSequence(seq);
      if (!targetTurnId && quote.sourceTurnId) {
        await baka.ensureTurnLoaded(quote.sourceTurnId, { isActive });
        targetTurnId = findLoadedBakaSequence(seq);
      }
      while (!targetTurnId && isActive() && baka.hasMoreBefore()) {
        const loaded = await baka.loadOlder();
        if (!loaded) break;
        targetTurnId = findLoadedBakaSequence(seq);
      }
      if (!isActive()) return;
      if (!targetTurnId) {
        notice.set(tr('Original message is unavailable'));
        return;
      }
      // Verify the exact sequence exists in that turn (never jump to a sibling message).
      const exactExists = baka.forTurn(targetTurnId).some((item) => item.sequence === seq);
      if (!exactExists) {
        notice.set(tr('Original message is unavailable'));
        return;
      }
      const turnAnchor = `baka/${targetTurnId}`;
      while (!displayKeys().includes(turnAnchor) && isActive() && historyWindow()?.before) {
        const loaded = await loadOlder();
        if (!loaded) break;
      }
      if (!isActive()) return;
      if (!displayKeys().includes(turnAnchor)) {
        notice.set(tr('Original message is unavailable'));
        return;
      }
      pendingBakaReplyRefine = null;
      clearTimeout(bakaReplyRefineTimer);
      const mountedNode = bakaMessageNodes.get(seq);
      let jumped = false;
      if (mountedNode) {
        jumped = await measureAndScrollBakaMessage(mountedNode, jumpSeq, turnAnchor);
      } else {
        pendingBakaReplyRefine = { sequence: seq, jumpSeq };
        jumped = showAnchor(turnAnchor, false);
        if (jumped) {
          const newlyMounted = bakaMessageNodes.get(seq);
          if (newlyMounted) {
            pendingBakaReplyRefine = null;
            clearTimeout(bakaReplyRefineTimer);
            bakaReplyRefineTimer = setTimeout(() => {
              void measureAndScrollBakaMessage(newlyMounted, jumpSeq, null);
            }, 40);
          }
        }
      }
      if (!isActive()) return;
      if (!jumped) {
        notice.set(tr('Original message is unavailable'));
        return;
      }
      clearTimeout(bakaSequenceHighlight);
      highlightedBakaSequence.set(seq);
      bakaSequenceHighlight = setTimeout(() => {
        if (alive) highlightedBakaSequence.set(null);
      }, 1800);
      returnJumpTarget.set(savedTarget);
      return;
    }
    if (sourceMessageId) {
      await jumpToUserMessageById(sourceMessageId);
    }
  };
  const commentDraft = (quote: QuoteRef) => {
    if (!canEditDraft() || !quote.text.trim()) return false;
    const result = upsertDraftQuote(quotes(), quote, restoringQuotes);
    if (!result) {
      notice.set(tr('Too many quotes'));
      return false;
    }
    quotes.set(result.quotes);
    changeDraft(draft());
    focusedQuote.set(result.index);
    return true;
  };
  const addDraftQuotes = (incoming: readonly QuoteRef[]) => {
    if (!canEditDraft() || incoming.length === 0) return false;
    const next = appendDistinctDraftQuotes(quotes(), incoming, restoringQuotes);
    if (!next) {
      notice.set(tr('Too many quotes'));
      return false;
    }
    quotes.set(next);
    changeDraft(draft());
    props.focusComposer();
    return true;
  };
  const setQuoteNote = (index: number, note: string | null): boolean => {
    if (!canEditDraft()) return false;
    const current = quotes();
    const updated = updateDraftQuoteNote(current, index, note, restoringQuotes);
    if (!updated) {
      notice.set(tr('Too many quotes'));
      return false;
    }
    if (updated === current) return true;
    quotes.set(updated);
    changeDraft(draft());
    return true;
  };
  // Save edits held while a send was being reserved.
  const releaseHeld = () => {
    holding = false;
    const edit = heldDraft;
    heldDraft = null;
    if (edit === null || !alive) return;
    pendingDraft = edit;
    startSave();
  };

  // Choosing a model answers the earlier send's complaint; other errors stay.
  effect(() => {
    if (backend() === null) return;
    untracked(() => {
      if (error() === tr('Choose a model before sending.')) error.set('');
    });
  });
  // Metadata follows the route's value, not observe()'s newly allocated backend
  // objects or live stream state. The durable backend remains the only choice.
  const modelRoute = computed(() => {
    const value = backend();
    return value === null ? null : routeKey(value);
  });
  const modelProjection = signal<{
    route: string | null;
    details: ModelDetails;
  }>({
    route: null,
    details: { kind: 'unavailable', message: uiMessage('Choose a model.') },
  });
  let modelGeneration = 0;
  let modelRead: {
    route: string;
    generation: number;
    task: Promise<void>;
  } | null = null;
  const modelDetails = (): ModelDetails => {
    const value = modelProjection();
    return value.route === modelRoute() ? value.details : { kind: 'loading' };
  };
  const refreshModel = (): Promise<void> => {
    if (!alive) return Promise.resolve();
    const route = modelRoute();
    const captured = backend();
    if (route === null || captured === null) {
      modelGeneration += 1;
      modelRead = null;
      modelProjection.set({
        route: null,
        details: { kind: 'unavailable', message: uiMessage('Choose a model.') },
      });
      return Promise.resolve();
    }
    if (modelRead?.route === route) return modelRead.task;
    const generation = ++modelGeneration;
    if (modelDetails().kind !== 'ready') {
      modelProjection.set({ route, details: { kind: 'loading' } });
    }
    const current = () => alive && generation === modelGeneration && modelRoute() === route;
    const task = Promise.resolve().then(async () => {
      try {
        if (!current()) return;
        const result = await host.query('agent', 'model', { backend: captured });
        if (!current()) return;
        modelProjection.set({
          route,
          details:
            result.kind === 'ready' && selectionForChoice(captured, result.choice)
              ? { kind: 'ready', choice: result.choice }
              : {
                  kind: 'unavailable',
                  message: uiMessage('Model unavailable: {model}.', {
                    model: backendName(captured),
                  }),
                },
        });
      } catch (reason) {
        if (current())
          modelProjection.set({
            route,
            details: { kind: 'unavailable', message: errorText(reason, 'Could not load models.') },
          });
      } finally {
        if (modelRead?.generation === generation) modelRead = null;
      }
    });
    modelRead = { route, generation, task };
    return task;
  };
  effect(() => {
    modelRoute();
    untracked(() => void refreshModel());
  });
  const selection = async (expectedBackend?: BackendIdentity) => {
    const observed = await observe();
    if (!alive) return null;
    const backend = observed.session.backend ?? observed.rememberedBackend;
    if (expectedBackend !== undefined && !sameBackend(backend ?? null, expectedBackend))
      throw new UiError('The model changed before confirmation. Send again to confirm it.');
    if (backend?.kind !== 'model') throw new UiError('This action requires a native model.');
    const resolved = await host.query('agent', 'model', { backend });
    if (!alive) return null;
    if (resolved.kind !== 'ready')
      throw new UiError('Model unavailable: {model}. Choose another model.', {
        model: backend.modelId,
      });
    return {
      model: nativeModelSelection(backend),
      thinkingLevel: backend.thinkingLevel ?? null,
    };
  };
  const discoverySelection = async () => {
    const observed = await observe();
    if (!alive) return null;
    const backend = observed.session.backend ?? observed.rememberedBackend;
    if (backend?.kind === 'model') {
      const resolved = await host.query('agent', 'model', { backend });
      if (!alive) return null;
      if (resolved.kind !== 'ready')
        throw new UiError('Model unavailable: {model}. Choose another model.', {
          model: backend.modelId,
        });
      return {
        model: nativeModelSelection(backend),
        thinkingLevel: backend.thinkingLevel ?? null,
      };
    }
    const catalog = await readSettingsModels(host, () => alive);
    if (!alive || !catalog) return null;
    const fallback = pickFallbackNativeModel(catalog);
    if (!fallback)
      throw new UiError('Add a native API model connection in Models settings to run discovery.');
    return {
      model: fallback.selection,
      thinkingLevel: null,
    };
  };
  // Goal iterations run on the conversation's own source, native model or external Agent.
  const goalBackend = async (): Promise<BackendIdentity> => {
    const observed = await observe();
    if (!alive) return null;
    const backend = observed.session.backend ?? observed.rememberedBackend;
    if (!backend) throw new UiError('Choose a model.');
    const resolved = await host.query('agent', 'model', { backend });
    if (!alive) return null;
    if (resolved.kind !== 'ready')
      throw new UiError('Model unavailable: {model}. Choose another model.', {
        model: backendName(backend),
      });
    return backend;
  };

  const terminal = (value: AgentExecution): value is ComposerContinuation['source'] =>
    value.state.kind === 'completed' ||
    value.state.kind === 'failed' ||
    value.state.kind === 'cancelled';
  // A history window is not the session tip. Only an exact tail supplies a
  // candidate, and execution() must still prove its durable state and fence.
  const executionSource = computed(() => {
    const active = runId();
    if (active !== null) return active;
    if (!atHistoryTail() || (historyWindow()?.through ?? -1) < readState().through) return null;
    return latestRunId() ?? rows().findLast((row) => row.runId !== undefined)?.runId ?? null;
  });
  const acceptExecution = (value: AgentExecution) => {
    if (value.sessionId !== sessionId) throw new UiError('Host observed a different session.');
    const previous = execution();
    if (previous?.runId === value.runId && previous.highWater > value.highWater) return;
    execution.set(value);
    if (terminal(value)) {
      run.set(value.state.kind === 'failed' ? 'failed' : 'idle');
      if (runId() === value.runId) {
        lastCompletedTurn.set(value.state.kind === 'completed' ? value.turnId : null);
        if (settledNoBackendRunId === value.runId) settledNoBackendRunId = null;
        runId.set(null);
        runBackend.set(null);
        runTurn.set(null);
        stoppingRun.set(null);
      }
    } else {
      // No live handle does not prove failure: a durable wait/blocker remains active.
      const nextBackend = nextRunBackendOnExecution({
        currentRunId: runId(),
        currentRunBackend: runBackend(),
        executionRunId: value.runId,
      });
      latestRunId.set(value.runId);
      runId.set(value.runId);
      runBackend.set(nextBackend);
      if (
        shouldObserveForRunBackend({
          runId: value.runId,
          runBackend: nextBackend,
          pendingObserve: pendingObserve !== null,
          settledNoBackendRunId,
        })
      ) {
        void observe().catch(report);
      }
      runTurn.set(value.turnId);
      switch (value.state.kind) {
        case 'admitted':
        case 'running':
        case 'waiting':
          run.set(value.state.kind);
          break;
      }
    }
  };
  effect(() => {
    const source = executionSource();
    executionRevision();
    readState().through;
    const loaded = ready();
    let current = true;
    untracked(() => {
      if (execution()?.runId !== source) execution.set(null);
      if (!loaded || source === null) return;
      void host
        .query('agent', 'execution', { sessionId, runId: source })
        .then((result) => {
          if (!alive || !current || executionSource() !== source) return;
          if (result.kind !== 'found') return;
          if (result.execution.runId !== source)
            throw new UiError('Host observed a different session.');
          batch(() => acceptExecution(result.execution));
        })
        .catch((reason) => {
          if (alive && current) report(reason);
        });
    });
    return () => {
      current = false;
    };
  });
  const continuationCandidate = computed<ComposerContinuation['source'] | null>(() => {
    const source = execution();
    if (
      !ready() ||
      archived() ||
      transcriptStatus().kind !== 'live' ||
      props.connectionLost() ||
      runnableQueued() ||
      runId() !== null ||
      backend()?.kind !== 'model' ||
      source === null ||
      source.runId !== executionSource() ||
      !terminal(source) ||
      source.state.kind === 'completed'
    )
      return null;
    return source;
  });
  const continuationReady = signal<{ runId: RunId; highWater: number } | null>(null);
  effect(() => {
    const candidate = continuationCandidate();
    workspace();
    executionRevision();
    readState().through;
    let current = true;
    untracked(() => {
      if (!candidate) {
        continuationReady.set(null);
        return;
      }
      if (
        continuationReady()?.runId !== candidate.runId ||
        continuationReady()?.highWater !== candidate.highWater
      )
        continuationReady.set(null);
      void host
        .query('agent', 'continuationAvailability', { sessionId, runId: candidate.runId })
        .then((result) => {
          if (
            !alive ||
            !current ||
            continuationCandidate()?.runId !== candidate.runId ||
            continuationCandidate()?.highWater !== candidate.highWater
          )
            return;
          if (
            result.kind === 'ready' &&
            result.source.runId === candidate.runId &&
            result.source.highWater === candidate.highWater
          )
            continuationReady.set({ runId: candidate.runId, highWater: candidate.highWater });
          else continuationReady.set(null);
        })
        .catch(() => {
          if (alive && current) continuationReady.set(null);
        });
    });
    return () => {
      current = false;
    };
  });
  const continuation = computed<ComposerContinuation | null>(() => {
    const source = continuationCandidate();
    const verified = continuationReady();
    if (
      !source ||
      !verified ||
      verified.runId !== source.runId ||
      verified.highWater !== source.highWater
    )
      return null;
    return { source };
  });
  const continueRun = async (source: AgentExecution, expectedBackend: BackendIdentity) => {
    const observed = continuation();
    if (
      !alive ||
      confirmingContinuation() ||
      runId() !== null ||
      draft().trim() ||
      attachments.files().length ||
      quotes().length ||
      sendBlock() !== null ||
      observed === null ||
      observed.source.sessionId !== source.sessionId ||
      observed.source.runId !== source.runId ||
      observed.source.highWater !== source.highWater ||
      !terminal(source) ||
      !sameBackend(backend(), expectedBackend)
    )
      return;
    continuing.set(true);
    try {
      const model = await selection(expectedBackend);
      if (!alive || !model || draft().trim() || attachments.files().length || quotes().length)
        return;
      // Re-read the exact source after model resolution; never reopen the old Run
      // merely because the current activation/handle is missing.
      const latest = await host.query('agent', 'execution', { sessionId, runId: source.runId });
      if (
        !alive ||
        latest.kind !== 'found' ||
        latest.execution.sessionId !== sessionId ||
        latest.execution.runId !== source.runId ||
        latest.execution.highWater !== source.highWater ||
        !terminal(latest.execution) ||
        runId() !== null ||
        draft().trim() ||
        attachments.files().length ||
        quotes().length ||
        !sameBackend(backend(), expectedBackend)
      )
        return;
      const result: AgentContinuationResult = await props.control('continueRun', {
        sessionId,
        sourceRunId: source.runId,
        sourceHighWater: source.highWater,
        ...model,
      });
      if (!alive) return;
      if (result.kind === 'rejected') notice.set(uiMessage(continuationRejected[result.reason]));
      else {
        if (result.execution.sessionId !== sessionId || result.execution.runId === source.runId)
          throw new UiError('Host returned an unexpected send result.');
        batch(() => acceptExecution(result.execution));
      }
      await observe();
    } catch (reason) {
      report(reason, 'Could not continue the response.');
    } finally {
      if (alive)
        batch(() => {
          continuing.set(false);
          executionRevision.set(executionRevision() + 1);
        });
    }
  };
  const inTranscript = (messageId: string) =>
    historyRows().byMessage.has(`${messageId}/body`) ||
    (atHistoryTail() && pendingMessages().some((row) => row.messageId === messageId));
  const settleReply = (
    reply: any,
    text?: string,
    files: DraftAttachment[] = [],
    quoted: QuoteRef[] = [],
    immediate = false,
  ) => {
    const outcome = reply?.receipt?.outcome;
    if (
      outcome?.kind === 'returned' &&
      outcome.result.kind === 'success' &&
      outcome.result.value?.kind === 'rejected'
    ) {
      if (outcome.result.value.reason === 'workspace_unavailable')
        void refreshWorkspace().catch(report);
      else if (outcome.result.value.reason === 'mcp_trust_required')
        void projectMcp.check().catch((reason) => {
          report(reason, 'Could not load project MCP servers.');
        });
    }
    const accepted = acceptedSend(reply, sessionId);
    if (!accepted) return;
    if (
      shouldProjectPendingSend(accepted, {
        immediate,
        activeRunId: runId(),
        atHistoryTail: atHistoryTail(),
      }) &&
      text !== undefined &&
      !historyRows().byMessage.has(`${accepted.messageId}/body`)
    ) {
      pendingMessages.set([
        ...pendingMessages().filter((row) => row.messageId !== accepted.messageId),
        localUserRow({
          key: `pending/${accepted.messageId}`,
          messageId: accepted.messageId,
          text,
          quotes: quoted,
          files,
        }),
      ]);
    }
  };

  const targetRunId = () => (stopping() ? null : runId());
  const nativeSteer = (delivery: 'steer' | 'queue') =>
    delivery === 'steer' && targetRunId() !== null && runBackend() === 'model';
  const modelLoading = (delivery: 'steer' | 'queue' = 'steer') =>
    !nativeSteer(delivery) && backend() !== null && modelDetails().kind === 'loading';
  const autoSending = () => {
    const pending = autoSend();
    return pending !== null && (!!pending.first || draft() === pending.text);
  };
  const sendSelection = (delivery: 'steer' | 'queue', expectedBackend?: BackendIdentity) => {
    const expectedRunId = targetRunId() ?? undefined;
    if (expectedRunId !== undefined && runBackend() === null)
      throw new UiError('Loading session history… Your draft is kept.');
    if (nativeSteer(delivery)) return { delivery, expectedRunId };
    const selected = backend();
    if (expectedBackend !== undefined && !sameBackend(selected, expectedBackend))
      throw new UiError('The model changed before confirmation. Send again to confirm it.');
    if (!selected) throw new UiError('Choose a model before sending.');
    const details = modelDetails();
    if (details.kind !== 'ready')
      throw new UiError('Model unavailable: {model}. Choose another model.', {
        model: backendName(selected),
      });
    return {
      delivery,
      expectedRunId,
      backend: selected,
    };
  };

  const transcriptError = () => {
    const failure = transcriptErrorMessage(transcriptStatus());
    return failure === null ? null : renderText(failure);
  };
  const sendBlockFor = (includeAutoSend: boolean): ComposerSendBlock | null => {
    const failure = transcriptError();
    if (failure !== null) return { kind: 'transcript', message: failure };
    if (transcriptStatus().kind === 'closing' || (ready() && transcriptStatus().kind !== 'live'))
      return {
        kind: 'transcript',
        message: tr('Reconnecting updates… Your draft is kept.'),
        transient: true,
      };
    if (!ready())
      return {
        kind: 'draft',
        message: tr('Loading session history… Your draft is kept.'),
        transient: true,
      };
    // A live 'opened' event names the Run before observe() reports its backend.
    if (runId() !== null && runBackend() === null)
      return { kind: 'draft', message: tr('Connecting…'), transient: true };
    if (archived() && formerBaka())
      return {
        kind: 'draft',
        message: tr(
          'This is a Baka that was replaced. It is read-only; restore it in Sessions to use it as a conversation.',
        ),
      };
    if (archived())
      return {
        kind: 'draft',
        message: tr(
          'This conversation is archived. Restore it in Sessions to send; your draft is kept.',
        ),
      };
    if (workspaceUnavailable())
      return { kind: 'workspace', message: tr('The workspace for this task is unavailable.') };
    if (!draftReady() || draftReloading() || restoringSends().size > 0)
      return { kind: 'draft', message: tr('Loading the saved draft…'), transient: true };
    if (savingFailed())
      return {
        kind: 'draft',
        message: tr('The draft could not be saved. Sending is unavailable.'),
      };
    const attachmentBlock = attachments.blocked();
    if (attachmentBlock) return attachmentBlock;
    if (confirmingContinuation())
      return { kind: 'draft', message: tr('Confirming continuation…'), transient: true };
    if (savingForward() || sending() || (includeAutoSend && autoSending()))
      return { kind: 'draft', message: tr('Saving message… New typing is kept.'), transient: true };
    if (freezeState().kind === 'failed')
      return {
        kind: 'draft',
        message: tr('Retry or remove the unsaved message before sending another.'),
      };
    if (!receiptsKnown())
      return { kind: 'draft', message: tr('Checking send status…'), transient: true };
    return null;
  };
  const sendBlock = () => sendBlockFor(true);

  const refreshSends = async () => {
    const operations = await pendingSends(client);
    if (alive) {
      unresolved.set(operations);
      receiptsKnown.set(true);
      const ids = new Set(operations.map((item) => item.id));
      sendErrors.set(new Map([...sendErrors()].filter(([id]) => ids.has(id))));
      sendDeliveries.set(new Map([...sendDeliveries()].filter(([id]) => ids.has(id))));
    }
    return operations;
  };
  const sendError = (id: string, reason: unknown) => {
    if (alive)
      sendErrors.set(
        new Map(sendErrors()).set(id, errorText(reason, 'Could not send the message.')),
      );
  };
  const confirmFrozen = async (id: string, frozen: FrozenSend) => {
    activeSends.set(new Map(activeSends()).set(id, frozen));
    try {
      let sent;
      if (
        sendRequiresProjectMcpCheck(frozen.selection, {
          isBaka: props.bakaSession?.() === sessionId,
          readOnly: permissions.snapshot()?.permissions.access === 'read_only',
        })
      ) {
        const result = await confirmAfterProjectMcp(
          projectMcp.check,
          async () => {
            await abandonSend(client, id);
          },
          () => confirmSend(client, id),
        );
        if (result.kind === 'approval_required') {
          sendError(id, new UiError('Approve workspace connections, then retry this message.'));
          return;
        }
        sent = result.value;
      } else {
        sent = await confirmSend(client, id);
      }
      if (alive)
        batch(() => {
          settledSends.set(new Set(settledSends()).add(id));
          settleReply(sent.reply, frozen.text, frozen.files, frozen.edit.quotes, startsRun(frozen));
        });
    } catch (reason) {
      if (alive && errorMessage(reason) === 'agent_workspace_unavailable') {
        sendError(
          id,
          new UiError(
            props.bakaSession?.() === sessionId
              ? 'Baka workspace is unavailable. Check your home folder or restart Baka, then retry.'
              : 'Not sent. Choose a workspace, then retry.',
          ),
        );
        void refreshWorkspace().catch(report);
      } else if (alive && errorMessage(reason) === 'agent_mcp_trust_required') {
        sendError(id, new UiError('Approve workspace connections, then retry this message.'));
        void projectMcp.check().catch((probeError) => {
          report(probeError, 'Could not load project MCP servers.');
        });
      } else {
        sendError(id, reason);
      }
    } finally {
      try {
        if (alive) await refreshSends();
      } catch (reason) {
        report(reason, 'Could not send the message.');
      }
      if (alive) {
        const next = new Map(activeSends());
        next.delete(id);
        activeSends.set(next);
        const settled = new Set(settledSends());
        if (settled.delete(id)) settledSends.set(settled);
      }
    }
  };
  const freezeSend = async (frozen: FrozenSend): Promise<boolean> => {
    if (!alive || sending()) return false;
    cancelPendingRestore();
    const reservation = { kind: 'reserving' as const, frozen };
    freezeState.set(reservation);
    const ownsReservation = () => alive && freezeState() === reservation;
    let operation: string | undefined;
    try {
      if (frozen.revision !== undefined) {
        // A lost local reply can be recovered by the exact draft revision;
        // message text is never used to infer whether an attempt already exists.
        const originals = await refreshSends();
        if (!ownsReservation()) return false;
        operation = originals.find((item) => item.draft?.revision === frozen.revision)?.id;
      }
      if (operation === undefined) {
        if (savingFailed()) {
          const stored = await loadDraft(client);
          if (!ownsReservation()) return false;
          if (stored.revision !== draftRevision) {
            throw new UiError('The draft could not be saved; it has not been sent.');
          }
          savingFailed.set(false);
          pendingDraft = frozen.edit;
        }
        const flushed = await flushDraft();
        if (!ownsReservation()) return false;
        if (!flushed || savingFailed()) {
          savingFailed.set(true);
          throw new UiError('The draft could not be saved; it has not been sent.');
        }
        frozen.revision = draftRevision;
        operation = await reserveSend(client, draftRevision, frozen.selection);
        draftWriteQueue.clear(host, sessionId);
      }
      if (!ownsReservation()) return false;
      releaseHeld();
      freezeState.set({ kind: 'idle' });
      void confirmFrozen(operation, frozen);
      return true;
    } catch (reason) {
      if (ownsReservation()) {
        freezeState.set({
          kind: 'failed',
          frozen,
          error: errorText(reason, 'Could not send the message.'),
        });
        return true;
      }
      return false;
    }
  };
  const send = async (
    text: string,
    expectedBackend?: BackendIdentity,
    first?: boolean,
    delivery: 'steer' | 'queue' = 'steer',
  ): Promise<boolean> => {
    if (!alive) return false;
    if (!hasComposerContent(text.trim(), attachments.files(), quotes())) {
      return false;
    }
    if (sendBlock()) {
      notice.set(
        uiMessage(
          'This message was not sent. Your draft is kept; check the status below before trying again.',
        ),
      );
      return false;
    }
    clearReadVisit();
    if (pausedAtUnread && atHistoryTail()) resumeHistoryFollowing();
    try {
      const capturedQuotes = quotes();
      const capturedAttachments = attachments.ids();
      if (pendingStop) {
        const stopped = await pendingStop;
        if (!alive || !stopped) return false;
        if (sendBlock()) {
          notice.set(
            uiMessage(
              'This message was not sent. Your draft is kept; check the status below before trying again.',
            ),
          );
          return false;
        }
        if (
          !first &&
          (draft() !== text ||
            !attachments.same(capturedAttachments) ||
            !sameValue(quotes(), capturedQuotes))
        ) {
          throw new UiError('The draft changed before confirmation. Send again to confirm it.');
        }
      }
      let targetBackend = expectedBackend;
      if (modelLoading(delivery)) {
        const capturedBackend = expectedBackend ?? backend() ?? undefined;
        checkingModel.set(true);
        try {
          await refreshModel();
        } finally {
          if (alive) checkingModel.set(false);
        }
        if (!alive) return false;
        if (sendBlock()) {
          notice.set(
            uiMessage(
              'This message was not sent. Your draft is kept; check the status below before trying again.',
            ),
          );
          return false;
        }
        if (
          !first &&
          (draft() !== text ||
            !attachments.same(capturedAttachments) ||
            !sameValue(quotes(), capturedQuotes))
        ) {
          throw new UiError('The draft changed before confirmation. Send again to confirm it.');
        }
        targetBackend = capturedBackend;
      }
      const baseSelection = sendSelection(delivery, targetBackend);
      const stageContext = buildStageContextPayload(props.activeStageContext?.() ?? null);
      const selected = stageContext ? { ...baseSelection, stageContext } : baseSelection;
      const edit = { text, quotes: capturedQuotes, ...attachments.snapshot() };
      const frozen: FrozenSend = {
        id: `draft-send-${++sendSequence}`,
        text,
        files: edit.attachments,
        edit,
        selection: selected,
      };
      const nextText = first && draft() !== text ? draft() : '';
      pendingDraft = edit;
      holding = true;
      error.set('');
      quotes.set([]);
      changeDraft(nextText);
      attachments.sent(edit.attachments.map((file) => file.id));
      return await freezeSend(frozen);
    } catch (reason) {
      report(reason, 'Could not send the message.');
      return false;
    }
  };

  const acceptedQueued = (original: SendOperation) =>
    original.receipt?.kind === 'recorded' &&
    original.receipt.outcome.kind === 'returned' &&
    acceptedSend({ receipt: original.receipt }, sessionId)?.kind === 'queued';
  const retryable = (original: SendOperation) =>
    sendDeliveries().get(original.id) === 'cancelled' ||
    original.abandoned ||
    sendReceiptFailure(original.receipt)?.retryable === true;
  const recoveryMode = (original: SendOperation): 'automatic' | 'manual' | 'none' => {
    if (original.abandoned || activeSends().has(original.id)) return 'none';
    const receipt = original.receipt;
    if (!receipt) return 'automatic';
    if (receipt.kind !== 'recorded') return 'manual';
    switch (receipt.outcome.kind) {
      case 'unresolved':
        return 'automatic';
      case 'unknown':
        return 'manual';
      case 'not_executed':
      case 'returned':
        return 'none';
    }
  };
  const needsRecovery = (original: SendOperation) => recoveryMode(original) === 'automatic';
  const pendingRecovery = () => !receiptsKnown() || unresolved().some(needsRecovery);
  const selectionAskMode = (): SelectionAskMode => {
    if (!alive || !draftReady() || savingFailed() || autoSend() !== null) return 'unavailable';
    if (modelDetails().kind !== 'ready') return 'needsModel';
    return connected() &&
      !sendBlock() &&
      receiptsKnown() &&
      !unresolved().some((original) => recoveryMode(original) !== 'none') &&
      !draft() &&
      !quotes().length &&
      !attachments.files().length
      ? 'send'
      : 'draft';
  };
  const checkSend = async (id: string) => {
    const original = unresolved().find((item) => item.id === id);
    if (!alive || !original || activeSends().has(id) || checkingSends().has(id)) return;
    checkingSends.set(new Set(checkingSends()).add(id));
    try {
      if (!acceptedQueued(original)) {
        const reply = await recoverSend(client, id);
        if (alive)
          settleReply(
            reply,
            original.correlation.draft.text,
            original.correlation.draft.attachments,
            original.correlation.draft.quotes ?? [],
            original.correlation.selection.expectedRunId === undefined,
          );
      }
      const delivery = await sendDelivery(client, id);
      if (alive) {
        sendDeliveries.set(new Map(sendDeliveries()).set(id, delivery));
        const errors = new Map(sendErrors());
        errors.delete(id);
        sendErrors.set(errors);
      }
    } catch (reason) {
      if (alive) sendDeliveries.set(new Map(sendDeliveries()).set(id, 'unknown'));
      sendError(id, reason);
    } finally {
      if (alive) {
        const next = new Set(checkingSends());
        next.delete(id);
        checkingSends.set(next);
        await refreshSends();
      }
    }
  };
  const retryOriginal = async (id: string) => {
    if (workspaceUnavailable()) return;
    if (pendingStop) {
      const stopped = await pendingStop;
      if (!alive || !stopped || workspaceUnavailable()) return;
    }
    const freezing = freezeState();
    if (freezing.kind !== 'idle' && freezing.frozen.id === id) {
      await freezeSend(freezing.frozen);
      return;
    }
    const original = unresolved().find((item) => item.id === id);
    if (
      !alive ||
      !original ||
      !retryable(original) ||
      activeSends().has(id) ||
      checkingSends().has(id) ||
      restoringSends().has(id)
    )
      return;
    try {
      const snapshot = original.correlation;
      const baseSelected = sendSelection(snapshot.selection.delivery);
      const prevStageContext = (snapshot.selection as { stageContext?: unknown }).stageContext;
      const selected = prevStageContext
        ? { ...baseSelected, stageContext: prevStageContext }
        : baseSelected;
      const retry: FrozenSend = {
        id,
        text: snapshot.draft.text,
        files: snapshot.draft.attachments,
        edit: {
          quotes: snapshot.draft.quotes ?? [],
          text: snapshot.draft.text,
          attachments: snapshot.draft.attachments,
          settledUploads: [],
        },
        selection: selected,
      };
      activeSends.set(new Map(activeSends()).set(id, retry));
      const next = await retrySend(client, id, selected);
      if (alive) {
        const active = new Map(activeSends());
        active.delete(id);
        activeSends.set(active);
        void confirmFrozen(next, retry);
      }
    } catch (reason) {
      const active = new Map(activeSends());
      active.delete(id);
      activeSends.set(active);
      sendError(id, reason);
    }
  };
  const editOriginal = async (id: string) => {
    if (
      !alive ||
      !draftReady() ||
      sending() ||
      activeSends().has(id) ||
      checkingSends().has(id) ||
      restoringSends().size > 0
    )
      return;
    const applyAtomicRestore = async (
      targetId: string,
      sourceDraft: { text: string; attachments: DraftAttachment[]; quotes?: QuoteRef[] },
    ) => {
      if (savingFailed()) {
        sendError(targetId, new UiError('The draft could not be saved; it has not been sent.'));
        return false;
      }
      const limit = draftQuoteLimit(restoredDraftQuotes(quotes(), sourceDraft.quotes));
      if (limit)
        throw new UiError(
          limit === 'full'
            ? 'Too many quotes'
            : 'Forwarded messages exceed the draft limit. Remove a card or select fewer messages.',
        );
      restoringQuotes = sourceDraft.quotes ?? [];
      holding = true;
      try {
        const flushed = await flushDraft();
        if (!alive || !flushed || savingFailed()) {
          if (alive)
            sendError(targetId, new UiError('The draft could not be saved; it has not been sent.'));
          return false;
        }
        const restored = await restoreSend(client, targetId, draftRevision);
        draftWriteQueue.clear(host, sessionId);
        if (!alive) return false;
        draftRevision = restored.revision;
        persistedDraftText = restored.text;
        if (heldDraft === null) {
          attachments.restore(restored.attachments);
          quotes.set(restored.quotes ?? []);
          draft.set(restored.text);
        } else {
          const merged = mergeRestoredIntoHeldDraft(heldDraft, sourceDraft);
          attachments.restore(merged.attachments);
          quotes.set(merged.quotes);
          draft.set(merged.text);
          heldDraft = merged;
        }
        return true;
      } finally {
        restoringQuotes = [];
        releaseHeld();
      }
    };

    const freezing = freezeState();
    if (freezing.kind !== 'idle' && freezing.frozen.id === id) {
      if (freezing.kind === 'reserving') return;
      const frozen = freezing.frozen;
      restoringSends.set(new Set(restoringSends()).add(id));
      try {
        let reservedOriginal: SendOperation | undefined;
        if (frozen.revision !== undefined) {
          const originals = await refreshSends();
          if (!alive) return;
          reservedOriginal = originals.find((item) => item.draft?.revision === frozen.revision);
        }
        if (reservedOriginal !== undefined) {
          if (savingFailed()) {
            sendError(id, new UiError('The draft could not be saved; it has not been sent.'));
            return;
          }
          releaseHeld();
          freezeState.set({ kind: 'idle' });
          if (await applyAtomicRestore(reservedOriginal.id, reservedOriginal.correlation.draft)) {
            await refreshSends();
            if (alive) props.focusComposer();
          }
          return;
        }
        if (savingFailed()) {
          const stored = await loadDraft(client);
          if (!alive) return;
          if (stored.revision !== draftRevision) {
            throw new UiError('The draft could not be saved; it has not been sent.');
          }
          savingFailed.set(false);
        }
        const current = attachments.snapshot();
        const merged = mergeRestoredIntoHeldDraft(
          {
            text: draft(),
            quotes: quotes(),
            attachments: current.attachments,
            settledUploads: [
              ...new Set([...frozen.edit.settledUploads, ...current.settledUploads]),
            ],
          },
          frozen.edit,
        );
        const limit = draftQuoteLimit(merged.quotes);
        if (limit)
          throw new UiError(
            limit === 'full'
              ? 'Too many quotes'
              : 'Forwarded messages exceed the draft limit. Remove a card or select fewer messages.',
          );
        await handoffFrozenSendToComposer({
          releaseToComposer: () => {
            batch(() => {
              holding = false;
              heldDraft = null;
              freezeState.set({ kind: 'idle' });
              attachments.restore(merged.attachments);
              quotes.set(merged.quotes);
              draft.set(merged.text);
            });
            pendingDraft = merged;
            startSave();
          },
          flush: flushDraft,
          isAlive: () => alive,
          onFlushFailed: () => {
            report(new UiError('Could not save the draft.'));
          },
          onComplete: () => {
            props.focusComposer();
          },
        });
      } catch (reason) {
        sendError(id, reason);
      } finally {
        if (alive) {
          const next = new Set(restoringSends());
          next.delete(id);
          restoringSends.set(next);
        }
      }
      return;
    }

    const original = unresolved().find((item) => item.id === id);
    if (!original || !retryable(original)) return;
    restoringSends.set(new Set(restoringSends()).add(id));
    try {
      if (await applyAtomicRestore(id, original.correlation.draft)) {
        await refreshSends();
        if (alive) props.focusComposer();
      }
    } catch (reason) {
      sendError(id, reason);
    } finally {
      if (alive) {
        const next = new Set(restoringSends());
        next.delete(id);
        restoringSends.set(next);
      }
    }
  };
  const dismissOriginal = async (id: string) => {
    if (!alive || activeSends().has(id) || checkingSends().has(id) || restoringSends().has(id))
      return;
    const freezing = freezeState();
    if (freezing.kind !== 'idle' && freezing.frozen.id === id) {
      if (freezing.kind === 'reserving') return;
      savingFailed.set(false);
      draftWriteQueue.clear(host, sessionId);
      releaseHeld();
      freezeState.set({ kind: 'idle' });
      return;
    }
    try {
      await dismissSend(client, id);
      if (alive) await refreshSends();
    } catch (reason) {
      sendError(id, reason);
    }
  };
  const sendStatuses = (): ComposerSendStatus[] => {
    const statuses = new Map<string, ComposerSendStatus>();
    const followups = new Set(
      queued()
        ?.entries.filter((entry) => entry.kind === 'followup')
        .map((entry) => entry.messageId),
    );
    const isBaka = props.bakaSession?.() === sessionId;
    for (const original of unresolved()) {
      const receiptFailure = sendReceiptFailure(original.receipt, { isBaka });
      const cancelled = sendDeliveries().get(original.id) === 'cancelled';
      const canRetry = cancelled || original.abandoned || receiptFailure?.retryable === true;
      const failed = canRetry || receiptFailure !== null;
      const checking = checkingSends().has(original.id);
      const restoring = restoringSends().has(original.id);
      const busy = checking || restoring;
      const detail = sendErrors().get(original.id);
      if (
        acceptedQueued(original) &&
        shouldHideAcceptedQueuedStatus({
          failed,
          detail,
          delivery: sendDeliveries().get(original.id),
          messageId: acceptedSend({ receipt: original.receipt }, sessionId).messageId,
          followups,
          inTranscript,
        })
      )
        continue;
      statuses.set(original.id, {
        id: original.id,
        text: original.correlation.draft.text,
        attachments: original.correlation.draft.attachments,
        quotes: original.correlation.draft.quotes ?? [],
        state: failed
          ? 'failed'
          : acceptedQueued(original) && sendDeliveries().get(original.id) !== 'unknown'
            ? 'accepted'
            : 'unknown',
        detail: checking
          ? tr('Checking send status…')
          : restoring
            ? tr('Saving message…')
            : receiptFailure
              ? renderText(receiptFailure.detail)
              : cancelled
                ? tr('Stopped before delivery. Your message is kept.')
                : detail
                  ? renderText(detail)
                  : original.abandoned
                    ? tr('Message was not sent.')
                    : acceptedQueued(original) && sendDeliveries().get(original.id) !== 'unknown'
                      ? tr('Received · waiting for the next step')
                      : tr('Delivery not confirmed. Check status before retrying.'),
        retryable: canRetry && !busy && !workspaceUnavailable(),
        busy,
      });
    }
    for (const [id, frozen] of activeSends()) {
      if (startsRun(frozen)) continue;
      statuses.set(id, {
        id,
        text: frozen.text,
        attachments: frozen.files,
        quotes: frozen.edit.quotes,
        state: 'sending',
        detail: tr('Sending…'),
        retryable: false,
        busy: true,
      });
    }
    const freezing = freezeState();
    if (
      freezing.kind === 'failed' ||
      (freezing.kind === 'reserving' && !startsRun(freezing.frozen))
    )
      statuses.set(freezing.frozen.id, {
        id: freezing.frozen.id,
        text: freezing.frozen.text,
        attachments: freezing.frozen.files,
        quotes: freezing.frozen.edit.quotes,
        state: freezing.kind === 'reserving' ? 'sending' : 'failed',
        detail: freezing.kind === 'reserving' ? tr('Saving message…') : renderText(freezing.error),
        retryable: freezing.kind === 'failed',
        busy: freezing.kind === 'reserving',
      });
    return [...statuses.values()];
  };
  const recover = async () => {
    if (!alive || recovering() || sending()) return;
    recovering.set(true);
    try {
      const originals = await refreshSends();
      for (const original of originals) {
        if (!alive) return;
        if (needsRecovery(original) || acceptedQueued(original)) await checkSend(original.id);
      }
    } catch (reason) {
      report(reason, 'Could not send the message.');
    } finally {
      if (alive) recovering.set(false);
    }
  };

  let checkedDeliveryKey = '';
  effect(() => {
    const queue = queued();
    const accepted = unresolved().filter(acceptedQueued);
    const key = JSON.stringify([
      queue?.revision,
      accepted.map((item) => item.id),
      [...activeSends().keys()],
      transcriptStatus().kind,
      props.connectionLost(),
    ]);
    if (key === checkedDeliveryKey) return;
    checkedDeliveryKey = key;
    if (queue && accepted.length)
      untracked(() => {
        const received = new Set(queue.entries.map((item) => item.messageId));
        const deliveries = new Map(sendDeliveries());
        for (const original of accepted) {
          const message = acceptedSend({ receipt: original.receipt }, sessionId);
          if (received.has(message.messageId)) deliveries.set(original.id, 'accepted');
          else void checkSend(original.id).catch(report);
        }
        sendDeliveries.set(deliveries);
      });
  });

  createPendingRecovery({
    pending: pendingRecovery,
    blocked: () => !draftReady() || sending() || recovering(),
    recover,
  });
  const stop = async (targetRunId: RunId | null): Promise<void> => {
    if (!alive || !targetRunId || runId() !== targetRunId || stopping()) return;
    stoppingRun.set(targetRunId);
    const token = ++stopSequence;
    const request = (async () => {
      try {
        const result = await props.control('stop', { sessionId, runId: targetRunId });
        if (!alive) return false;
        if (!result.requested) await observe();
        // Stop is a durable admission fence, not proof that in-flight work ended.
        return true;
      } catch (reason) {
        if (alive && stoppingRun() === targetRunId) stoppingRun.set(null);
        report(reason, 'Could not stop the response.');
        return false;
      } finally {
        if (stopSequence === token) pendingStop = null;
      }
    })();
    pendingStop = request;
    await request;
  };
  const chooseReading = ({ owner, mode }: { owner: string; mode: 'chat' | 'trajectory' }) => {
    if (!alive || owner !== sessionId || reading() === mode) return;
    const anchor = visibleTurn();
    pendingTrajectoryAnchor = null;
    cancelPendingChoiceJump();
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    batch(() => {
      innerReader.set(null);
      reading.set(mode);
    });
    const window = historyWindow();
    const desired = chatHistoryView();
    const atTail = atHistoryTail() && !historyFollowPaused();
    const rowsAtAnchor = anchor === null ? undefined : historyRows().byTurn.get(anchor);
    const row =
      rowsAtAnchor?.find((row) => row.role === 'user' && !activityMessage(row.origin)) ??
      rowsAtAnchor?.find((row) => row.finalOutput) ??
      rowsAtAnchor?.[0];
    if (window ? window.view !== desired : windowTask !== null && windowTaskView !== desired) {
      const position: HistoryPosition =
        window && !atTail && row?.position
          ? {
              kind: 'row',
              position: row.position,
              field: row.field === 'thinking' ? 'thinking' : 'body',
            }
          : { kind: 'tail' };
      const through =
        window && position.kind === 'row' && row
          ? historyRowThrough(row, window.through)
          : (window?.through ?? null);
      void resetHistory(position, through, undefined, () => reading() === mode, desired)
        .then((opened) => {
          if (!opened || reading() !== mode) return;
          if (position.kind === 'tail') resumeHistoryFollowing();
          else if (anchor !== null) scrollToTurn(anchor);
        })
        .catch(report);
    } else if (historyFollowPaused() && anchor !== null) scrollToTurn(anchor);
    else if (atHistoryTail()) resumeHistoryFollowing();
  };
  const sendRendered = ({
    owner,
    text,
    backend: expectedBackend,
    attachments: files,
    quotes: selectedQuotes,
    delivery = 'steer',
  }: SendAction) => {
    if (
      !alive ||
      owner !== sessionId ||
      draft() !== text ||
      !attachments.same(files) ||
      !sameValue(quotes(), selectedQuotes ?? []) ||
      (!nativeSteer(delivery) && !sameBackend(backend(), expectedBackend))
    )
      return;
    void send(text, expectedBackend, false, delivery);
  };
  const submitExternalPrompt = (
    text: string,
    externalQuotes: QuoteRef[],
  ): { kind: 'blocked' | 'reported'; reason: UiText } | null => {
    if (!alive || (!text.trim() && externalQuotes.length === 0))
      return { kind: 'blocked', reason: uiMessage('Could not send the message.') };
    if (pendingStop !== null) return { kind: 'blocked', reason: uiMessage('Stopping…') };
    if (externalQuotes.length > 16) return { kind: 'reported', reason: tr('Too many quotes') };
    const block = sendBlock();
    if (block) return { kind: 'reported', reason: block.message };
    const delivery = 'steer';
    if (modelLoading(delivery)) return { kind: 'blocked', reason: uiMessage('Loading models…') };
    let selected: ReturnType<typeof sendSelection>;
    try {
      selected = sendSelection(delivery, backend() ?? undefined);
    } catch (reason) {
      return { kind: 'reported', reason: errorText(reason, 'Could not send the message.') };
    }
    const savedComposerEdit: ComposerDraftEdit = {
      text: draft(),
      quotes: quotes(),
      ...attachments.snapshot(),
    };
    const externalEdit: ComposerDraftEdit = {
      text,
      quotes: externalQuotes,
      attachments: [],
      settledUploads: [],
    };
    const frozen: FrozenSend = {
      id: `draft-send-${++sendSequence}`,
      text,
      files: [],
      edit: externalEdit,
      selection: selected,
    };
    clearReadVisit();
    pendingDraft = externalEdit;
    heldDraft = savedComposerEdit;
    holding = true;
    error.set('');
    void freezeSend(frozen);
    return null;
  };
  const sendExternalPrompt: ConversationHandle['sendExternalPrompt'] = (input) => {
    const failure = submitExternalPrompt(
      typeof input === 'string' ? input : (input.text ?? ''),
      typeof input === 'string' ? [] : (input.quotes ?? []).filter((q) => q.text.trim()),
    );
    if (failure) {
      if (failure.kind === 'reported') notice.set(failure.reason);
      return failure.kind;
    }
    if (props.compact || (pausedAtUnread && atHistoryTail())) resumeHistoryFollowing();
    return 'sent';
  };
  const canRetrySpec = () => ready() && connected() && !archived();
  const retrySpecBusy = () => sending() || activeSends().size > 0;
  const sendSpecRetry = (prompt: string, quote?: QuoteRef): boolean => {
    const result = sendExternalPrompt(quote ? { text: prompt, quotes: [quote] } : prompt);
    if (result === 'sent') {
      ownHandle.jumpLatest(null);
      return true;
    }
    return false;
  };
  const rowRetrySpec = (getRow: () => Row): SpecRetryControl => ({
    canSend: canRetrySpec,
    busy: retrySpecBusy,
    send: (prompt) => {
      const current = getRow();
      const quote: QuoteRef | undefined =
        current.messageId || current.turnId
          ? {
              text: specReplyExcerpt(current.text, tr('Could not display this interface.')),
              ...(current.messageId ? { sourceMessageId: current.messageId } : {}),
              ...(current.turnId ? { sourceTurnId: current.turnId } : {}),
            }
          : undefined;
      return sendSpecRetry(prompt, quote);
    },
  });
  const bakaRetrySpec = (turnId: string) => ({
    canSend: canRetrySpec,
    busy: retrySpecBusy,
    send: (prompt: string, message: BakaTranscriptMessage) =>
      sendSpecRetry(
        prompt,
        buildBakaQuote(
          turnId,
          message,
          specReplyExcerpt(message.text, tr('Could not display this interface.')),
        ),
      ),
  });
  effect(() => {
    const check = connected() && !archived() && !!workspace();
    workspaceUnavailable.set(false);
    if (check) void refreshWorkspace().catch(report);
    else workspaceCheck++;
  });
  const isSessionEmpty = () =>
    ready() &&
    runId() === null &&
    rows().length === 0 &&
    baka.calls().length === 0 &&
    live().length === 0 &&
    unresolved().length === 0 &&
    opening() === null &&
    activeSends().size === 0 &&
    freezeState().kind === 'idle' &&
    pendingMessages().length === 0 &&
    (queued()?.entries.length ?? 0) === 0 &&
    toolActivity().length === 0;
  const predictedMessage = signal<ReturnType<ComposerPrediction['current']>>(null);
  const predictionPending = signal(false);
  const predictionPrefsVersion = signal(0);
  const hintStore = sharedCapabilityHintStore(Storage);
  const hintStoreVersion = signal(0);
  const emptyHintDismissed = signal(false);
  const unsubscribePredictionPrefs = subscribePredictionPreferences(
    () => predictionPrefsVersion.set(predictionPrefsVersion() + 1),
    host.rootId,
  );
  const unsubscribeHintStore = hintStore.subscribe(() =>
    hintStoreVersion.set(hintStoreVersion() + 1),
  );
  const messagePrediction = createMessagePrediction({
    rootId: host.rootId,
    sessionId,
    preferences: () => host.query('settings', 'assistantPreferences', {}),
    begin: (input) => host.beginControl('predictNextMessage', input),
    changed: (value) => predictedMessage.set(value),
    statusChanged: (pending) => predictionPending.set(pending),
    report: (reason) => console.warn('Message prediction failed:', reason),
  });
  const predictionEligible = () =>
    ready() &&
    props.visible() &&
    connected() &&
    !archived() &&
    runId() === null &&
    !runnableQueued() &&
    !sending() &&
    !recovering() &&
    !confirmingContinuation();
  const capabilityHintContext = (): ComposerHintContext | null => {
    if (parentSessionId() !== null || !isSessionEmpty()) return null;
    const identity = bakaView();
    if (identity === 'baka') return 'makabaka';
    if (identity === 'ordinary') return 'workspace';
    return null;
  };
  const prediction: ComposerPrediction = {
    current: () => {
      const real = predictedMessage();
      if (real !== null) return real;
      predictionPrefsVersion();
      hintStoreVersion();
      if (emptyHintDismissed() || predictionPending()) return null;
      const context = capabilityHintContext();
      if (!capabilityHintsAllowed(predictionPreferences(host.rootId), context)) return null;
      if (
        !predictionEligible() ||
        interactions().entries.length > 0 ||
        sendBlock() !== null ||
        !draftReady() ||
        attachments.restoring() ||
        hasComposerContent(draft(), attachments.files(), quotes()) ||
        attachments.blocked() !== null
      )
        return null;
      return hintStore.pick(context!, sessionId, tr);
    },
    dismiss: (sourceTurnId) => {
      if (isCapabilityHintSource(sourceTurnId)) {
        emptyHintDismissed.set(true);
        hintStore.retire(sourceTurnId);
        return;
      }
      messagePrediction.presentation.dismiss(sourceTurnId);
    },
  };
  effect(() => {
    predictionPrefsVersion();
    const eligible = predictionEligible();
    const composer =
      !draftReady() || attachments.restoring()
        ? 'restoring'
        : hasComposerContent(draft(), attachments.files(), quotes()) ||
            attachments.blocked() !== null
          ? 'occupied'
          : 'empty';
    untracked(() => {
      messagePrediction.eligible(eligible, composer);
      if (
        eligible &&
        composer === 'empty' &&
        isSessionEmpty() &&
        predictionPreferences(host.rootId) === null
      ) {
        void ensurePredictionPreferences(
          () => host.query('settings', 'assistantPreferences', {}),
          host.rootId,
        ).catch((reason) => console.warn('Prediction preferences failed:', reason));
      }
    });
  });
  effect(() => {
    const current = pendingMessages();
    if (!current.length) return;
    if (!atHistoryTail()) {
      pendingMessages.set([]);
      return;
    }
    const cancelledIds = new Set(
      unresolved()
        .filter((item) => sendDeliveries().get(item.id) === 'cancelled')
        .map((item) => acceptedSend({ receipt: item.receipt }, sessionId)?.messageId)
        .filter((id): id is string => typeof id === 'string'),
    );
    const waitingFollowups =
      runId() !== null
        ? new Set(
            queued()
              ?.entries.filter((entry) => entry.kind === 'followup')
              .map((entry) => entry.messageId),
          )
        : null;
    const next = current.filter(
      (row) =>
        row.messageId === undefined ||
        (!cancelledIds.has(row.messageId) && !waitingFollowups?.has(row.messageId)),
    );
    if (next.length !== current.length) pendingMessages.set(next);
  });
  const queueSession: ComposerQueue = {
    sessionId,
    snapshot: queued,
    running: () => connected() && runId() !== null && !stopping(),
    async read(messageId, expectedRevision) {
      if (!alive) throw new UiError('This conversation is closed.');
      return host.query('agent', 'queueMessage', {
        sessionId,
        messageId,
        expectedRevision,
      });
    },
    async change(expectedRevision, edit) {
      if (!alive) throw new UiError('This conversation is closed.');
      return props.control('editQueue', { sessionId, expectedRevision, edit });
    },
  };
  const executionWaitMessage = computed(() => {
    if (!connected()) return '';
    const state = execution()?.state;
    if (
      state?.kind === 'waiting' &&
      state.authorityUnavailable &&
      !interactions().entries.length &&
      !projectMcp.proposal()
    )
      return tr('Waiting for access to be restored');
    return '';
  });
  const STREAMING_EXTRACT_DEBOUNCE_MS = 1200;
  const SCAN_PUBLISH_THROTTLE_MS = 250;
  const standaloneInspector = signal(false);
  const panel = () => (floatingBaka() ? props.bakaPanel : undefined);
  const inspectorOpen = () => (panel() ? panel()!.current() === 'details' : standaloneInspector());
  const inspectorVisible = () => props.visible() || panel()?.current() === 'details';
  const setInspectorOpen = (open: boolean) => {
    const owner = panel();
    if (!owner) standaloneInspector.set(open);
    else if (open) owner.select('details');
    else if (owner.current() === 'details') owner.close();
  };
  const inspectorMounted = signal(false);
  const assetsFocusTick = signal(0);
  const olderScanComplete = signal(false);
  const assetsScanError = createText();
  const inspectorLinks = signal<readonly SessionLink[]>([]);
  const assetIndex = new SessionAssetIndex();
  const parsedTargets = new WeakMap<object, { text: string; targets: readonly DocumentTarget[] }>();
  const bakaMessageRefTokens = new WeakMap<object, object>();
  const assetSourceOrder = new Map<string, number>();
  const deferredStreamingRows = new Map<string, Row>();
  const indexedRowCoverage = new Map<string, RowCoverageSummary>();
  const workerReportsByTurn = new Map<string, Map<string, WorkerReportSummary>>();
  const turnFallbackPositions = new Map<string, BakaTurnFallbackPosition>();
  const bakaTurnReportState = new Map<string, string>();
  let streamingFlushTimer: ReturnType<typeof setTimeout> | undefined;
  let nextAssetSourceOrder = 0;
  let assetJumpSeq = 0;
  let indexedHistoryRef: HistoryRows | null = null;
  let indexedBakaView: 'unknown' | 'baka' | 'ordinary' | null = null;
  let indexedWorkspace: string | undefined;

  const commitAssetIndexBatch = (fn: () => void, forcePublish = false) => {
    const prevList = assetIndex.list();
    try {
      assetIndex.batch(fn);
    } finally {
      const nextList = assetIndex.list();
      if (forcePublish || nextList !== prevList) {
        inspectorLinks.set(nextList);
      }
    }
  };

  const clearStreamingFlushTimer = () => {
    if (streamingFlushTimer !== undefined) {
      clearTimeout(streamingFlushTimer);
      streamingFlushTimer = undefined;
    }
  };

  cancelAssetJump = () => {
    assetJumpSeq += 1;
  };

  cleanup(() => {
    cancelAssetJump();
    clearStreamingFlushTimer();
    deferredStreamingRows.clear();
    indexedRowCoverage.clear();
    workerReportsByTurn.clear();
    turnFallbackPositions.clear();
    bakaTurnReportState.clear();
    assetIndex.clear();
  });

  const orderForAssetSource = (sourceKey: string): number => {
    let order = assetSourceOrder.get(sourceKey);
    if (order === undefined) {
      order = nextAssetSourceOrder++;
      assetSourceOrder.set(sourceKey, order);
    }
    return order;
  };

  const targetsForText = (owner: object, text: string) => {
    const cached = parsedTargets.get(owner);
    if (cached && cached.text === text) return cached.targets;
    const targets = sharedDocumentTargetsCache.get(text, (source) => TextView.parse(source));
    parsedTargets.set(owner, { text, targets });
    return targets;
  };

  const formatFallbackAttachmentLabel = (number: number) => tr('Attachment {number}', { number });

  const extractRowAssets = (
    row: Row,
    bakaChat: boolean,
    workspacePath: string | undefined,
    coverage: RowTextCoverage,
  ) => {
    if (!isScanEligibleHistoryRow(row, { bakaChat })) return [];
    const rowId = stableRowId(row);
    const sourceKey = `row:${row.key}`;
    const anchor: SessionAssetAnchor = {
      anchorSessionId: sessionId,
      entryKey: rowId,
      rowId,
      sourceKey: row.key,
      position: row.position,
      messageId: row.messageId,
      through: row.metadataThrough ?? latestKnown,
      turnId: historyTurnKey(row),
      sourceKind: 'row',
      at: row.timestamp ?? 0,
      order: orderForAssetSource(sourceKey),
      ...(row.order ? { historyOrder: row.order } : {}),
    };
    const defaultTargetSessionId =
      row.role === 'user' ? (senderSession(row.origin) ?? sessionId) : sessionId;
    const docMentions = coverage.hasPrefix
      ? extractDocumentAssetMentions(targetsForText(row, coverage.prefixText), {
          actor: row.role === 'assistant' ? 'assistant' : 'user',
          anchor,
          resolveTargetSessionId: () => defaultTargetSessionId,
          workspacePath,
        })
      : [];
    const attachmentMentions = extractHistoryAttachmentMentions(row.attachments, {
      targetSessionId: sessionId,
      position: row.position,
      through: row.metadataThrough ?? latestKnown,
      anchor,
      formatFallbackLabel: formatFallbackAttachmentLabel,
    });
    return attachmentMentions.length > 0 ? [...docMentions, ...attachmentMentions] : docMentions;
  };

  const recordTurnFallback = (
    turnKey: string | undefined,
    position: HistoryRowAddress | undefined,
    through: number,
    field: string,
  ) => {
    if (turnKey === undefined || !position) return;
    const normalizedField: HistoryField = field === 'thinking' ? 'thinking' : 'body';
    turnFallbackPositions.set(
      turnKey,
      preferBakaTurnFallback(turnFallbackPositions.get(turnKey), {
        position,
        through,
        field: normalizedField,
      }),
    );
  };

  const recordWorkerReportSummaries = (
    turnKey: string | undefined,
    summaries: readonly WorkerReportSummary[],
  ): string | undefined => {
    if (turnKey === undefined || summaries.length === 0) return undefined;
    let bucket = workerReportsByTurn.get(turnKey);
    if (!bucket) {
      bucket = new Map();
      workerReportsByTurn.set(turnKey, bucket);
    }
    let updated = false;
    for (const summary of summaries) {
      const existing = bucket.get(summary.key);
      if (
        !existing ||
        isMoreCompleteCoverage(existing.coverage, summary.coverage) ||
        existing.attachmentIds.join(',') !== summary.attachmentIds.join(',')
      ) {
        bucket.set(summary.key, summary);
        updated = true;
      }
    }
    return updated ? turnKey : undefined;
  };

  const recordWorkerReportRow = (row: Row, coverage?: RowTextCoverage): string | undefined => {
    const turnKey = historyTurnKey(row);
    recordTurnFallback(turnKey, row.position, row.metadataThrough ?? latestKnown, row.field);
    if (turnKey === undefined) return undefined;
    const summaries: WorkerReportSummary[] = [];
    const raw = extractWorkerReportSummary(row, coverage);
    if (raw) summaries.push(raw);
    summaries.push(...extractFoldedWorkerReportSummaries(row));
    return recordWorkerReportSummaries(turnKey, summaries);
  };

  type BakaWindowCoverage = {
    scanDone: boolean;
    windowBefore: unknown | null | undefined;
    windowAfter: unknown | null | undefined;
    turnBounds: TurnWindowBounds | null;
  };

  const buildBakaWindowCoverage = (known: HistoryRows): BakaWindowCoverage => {
    const scanDone = olderScanComplete();
    const win = historyWindow();
    const wholeWindow = win?.before === null && win?.after === null;
    return {
      scanDone,
      windowBefore: win?.before,
      windowAfter: win?.after,
      turnBounds:
        scanDone || wholeWindow
          ? null
          : buildTurnWindowBounds(known.ordered.map((r) => historyTurnKey(r))),
    };
  };

  const bakaTurnReportSignature = (
    reports: readonly WorkerReportSummary[],
    ready: boolean,
  ): string => {
    let sig = ready ? '1|' : '0|';
    for (const reportRow of reports) {
      sig += `${reportRow.key}:${reportRow.originKind}:${reportRow.senderSessionId}:${reportRow.metadataThrough}:${reportRow.attachmentCount}:${reportRow.textLength}:${reportRow.attachmentIds.join(',')};`;
    }
    return sig;
  };

  const syncBakaTurn = (
    turn: string,
    messages: readonly BakaTranscriptMessage[],
    known: HistoryRows,
    workspacePath: string | undefined,
    coverage: BakaWindowCoverage,
    forceAll = false,
  ): boolean => {
    const reports = [...(workerReportsByTurn.get(turn)?.values() ?? [])];
    const reportsReady = isBakaTurnReportsReady({
      turn,
      olderScanComplete: coverage.scanDone,
      windowBefore: coverage.windowBefore,
      windowAfter: coverage.windowAfter,
      knownHasTurn: known.byTurn.has(turn),
      turnBounds: coverage.turnBounds,
    });
    const sig = bakaTurnReportSignature(reports, reportsReady);
    const forceTurn = forceAll || bakaTurnReportState.get(turn) !== sig;
    bakaTurnReportState.set(turn, sig);
    const fallbackPos = turnFallbackPositions.get(turn);
    let changed = false;
    for (const message of messages) {
      const sourceKey = `baka:${turn}:${message.sequence}:${message.index}`;
      let messageToken = bakaMessageRefTokens.get(message);
      if (!messageToken) {
        messageToken = {};
        bakaMessageRefTokens.set(message, messageToken);
      }
      const updated = assetIndex.upsertSource(
        sourceKey,
        messageToken,
        () => {
          const anchor: SessionAssetAnchor = {
            anchorSessionId: sessionId,
            entryKey: `baka/${turn}`,
            sourceKey,
            turnId: turn,
            sourceKind: 'baka',
            at: message.at,
            order: orderForAssetSource(sourceKey),
            bakaSequence: message.sequence,
            bakaIndex: message.index,
            ...(fallbackPos
              ? {
                  position: fallbackPos.position,
                  positionField: fallbackPos.field,
                  through: fallbackPos.through,
                }
              : {}),
          };
          const docMentions = extractDocumentAssetMentions(targetsForText(message, message.text), {
            actor: 'assistant',
            anchor,
            resolveTargetSessionId: (target) =>
              reportedImageSessionFromSummaries(reports, target) ?? sessionId,
            workspacePath,
            skipAmbiguousAttachments: !reportsReady,
          });
          const attMentions = extractArtifactAttachmentMentions(message.attachments, {
            targetSessionId: sessionId,
            anchor,
          });
          return attMentions.length > 0 ? [...docMentions, ...attMentions] : docMentions;
        },
        { force: forceTurn },
      );
      if (updated) changed = true;
    }
    return changed;
  };

  const syncBakaAssets = (
    known: HistoryRows,
    workspacePath: string | undefined,
    forceAll = false,
  ): boolean => {
    if (stableBakaView() !== 'baka') {
      bakaTurnReportState.clear();
      return assetIndex.pruneSources(new Set(), 'baka:');
    }
    const coverage = buildBakaWindowCoverage(known);
    const activeBakaKeys = new Set<string>();
    const activeTurns = new Set<string>();
    return assetIndex.batch(() => {
      for (const [turn, messages] of baka.turns()) {
        activeTurns.add(turn);
        for (const message of messages) {
          activeBakaKeys.add(`baka:${turn}:${message.sequence}:${message.index}`);
        }
        syncBakaTurn(turn, messages, known, workspacePath, coverage, forceAll);
      }
      for (const turn of [...bakaTurnReportState.keys()]) {
        if (!activeTurns.has(turn)) bakaTurnReportState.delete(turn);
      }
      assetIndex.pruneSources(activeBakaKeys, 'baka:');
    });
  };

  const stageDeferredStreamingRow = (row: Row) => {
    deferredStreamingRows.set(
      row.key,
      preferNewerStreamingRow(deferredStreamingRows.get(row.key), row),
    );
  };

  const scheduleStreamingFlush = () => {
    clearStreamingFlushTimer();
    streamingFlushTimer = setTimeout(() => {
      streamingFlushTimer = undefined;
      if (alive && inspectorOpen() && inspectorVisible()) flushDeferredStreamingRows();
    }, STREAMING_EXTRACT_DEBOUNCE_MS);
  };

  const upsertRowsIntoAssetIndex = (
    rowsToMerge: readonly Row[],
    bakaChat: boolean,
    workspacePath: string | undefined,
    options?: { flushStreaming?: boolean; affectedBakaTurns?: Set<string> },
  ): boolean => {
    const activeTurn = runTurn();
    let deferredAny = false;
    const changed = assetIndex.batch(() => {
      for (const row of rowsToMerge) {
        const sourceKey = `row:${row.key}`;
        if (!options?.flushStreaming && isActiveStreamingRow(row, activeTurn)) {
          if (isScanEligibleHistoryRow(row, { bakaChat })) {
            stageDeferredStreamingRow(row);
            deferredAny = true;
          }
          continue;
        }
        if (!options?.flushStreaming) deferredStreamingRows.delete(row.key);
        const cov = rowTextCoverage(row);
        const updatedTurn = recordWorkerReportRow(row, cov);
        if (updatedTurn !== undefined) options?.affectedBakaTurns?.add(updatedTurn);
        if (!isScanEligibleHistoryRow(row, { bakaChat })) {
          indexedRowCoverage.delete(row.key);
          assetIndex.removeSource(sourceKey);
          continue;
        }
        const summary = toRowCoverageSummary(row, cov);
        const existingCov = indexedRowCoverage.get(row.key);
        if (existingCov && !isMoreCompleteCoverage(existingCov, summary)) {
          continue;
        }
        assetIndex.upsertSource(
          sourceKey,
          summary,
          () => extractRowAssets(row, bakaChat, workspacePath, cov),
          { force: existingCov !== undefined },
        );
        indexedRowCoverage.set(row.key, summary);
      }
    });
    if (deferredAny) scheduleStreamingFlush();
    return changed;
  };

  const flushDeferredStreamingRows = (onlyTurnNotEqual?: string | null) => {
    if (!inspectorOpen() || deferredStreamingRows.size === 0) return;
    const known = historyRows();
    const bakaChat = stableBakaView() !== 'ordinary';
    const ws = workspace() || undefined;
    const ready: Row[] = [];
    for (const [key, pending] of [...deferredStreamingRows.entries()]) {
      if (onlyTurnNotEqual !== undefined && pending.turnId === onlyTurnNotEqual) continue;
      const fromKnown = known.byKey.get(key);
      const candidate = fromKnown ? preferMoreCompleteRow(pending, fromKnown) : pending;
      deferredStreamingRows.delete(key);
      ready.push(candidate);
    }
    if (deferredStreamingRows.size === 0) clearStreamingFlushTimer();
    if (ready.length > 0) {
      commitAssetIndexBatch(() => {
        upsertRowsIntoAssetIndex(ready, bakaChat, ws, { flushStreaming: true });
      });
    }
  };

  mergeInspectorRows = (changedRows: readonly Row[]) => {
    if (!inspectorOpen() || changedRows.length === 0) return;
    const view = stableBakaView();
    const bakaChat = view !== 'ordinary';
    const ws = workspace() || undefined;
    const activeTurn = runTurn();
    const known = historyRows();
    const readyRows: Row[] = [];
    let deferredAny = false;
    for (const row of changedRows) {
      if (isActiveStreamingRow(row, activeTurn)) {
        if (isScanEligibleHistoryRow(row, { bakaChat })) {
          stageDeferredStreamingRow(row);
          deferredAny = true;
        }
        continue;
      }
      const fromKnown = known.byKey.get(row.key);
      readyRows.push(fromKnown && fromKnown !== row ? preferMoreCompleteRow(fromKnown, row) : row);
    }
    if (deferredAny) scheduleStreamingFlush();
    const affectedBakaTurns = new Set<string>();
    commitAssetIndexBatch(() => {
      if (readyRows.length > 0) {
        upsertRowsIntoAssetIndex(readyRows, bakaChat, ws, { affectedBakaTurns });
      }
      if (view === 'baka' && affectedBakaTurns.size > 0) {
        const coverage = buildBakaWindowCoverage(known);
        for (const turn of affectedBakaTurns) {
          const messages = baka.forTurn(turn);
          if (messages.length > 0) {
            syncBakaTurn(turn, messages, known, ws, coverage);
          }
        }
      }
    });
  };

  const syncWindowIntoAssetIndex = (fullReset: boolean) => {
    const known = historyRows();
    const view = stableBakaView();
    const bakaChat = view !== 'ordinary';
    const ws = workspace() || undefined;
    const activeTurn = runTurn();
    indexedHistoryRef = known;
    indexedBakaView = view;
    indexedWorkspace = ws;
    if (fullReset) {
      bakaTurnReportState.clear();
      indexedRowCoverage.clear();
      workerReportsByTurn.clear();
      assetIndex.clear();
      assetSourceOrder.clear();
      nextAssetSourceOrder = 0;
    }
    const readyFromDeferred: Row[] = [];
    let hasPendingStreaming = false;
    for (const [key, row] of [...deferredStreamingRows.entries()]) {
      const fromKnown = known.byKey.get(key);
      const candidate = !fromKnown
        ? row
        : isActiveStreamingRow(fromKnown, activeTurn)
          ? preferNewerStreamingRow(row, fromKnown)
          : preferMoreCompleteRow(row, fromKnown);
      if (!isActiveStreamingRow(candidate, activeTurn)) {
        deferredStreamingRows.delete(key);
        readyFromDeferred.push(candidate);
      } else {
        deferredStreamingRows.set(key, candidate);
        hasPendingStreaming = true;
      }
    }
    if (hasPendingStreaming && streamingFlushTimer === undefined) {
      scheduleStreamingFlush();
    }
    commitAssetIndexBatch(() => {
      upsertRowsIntoAssetIndex(known.ordered, bakaChat, ws);
      if (readyFromDeferred.length > 0) {
        upsertRowsIntoAssetIndex(readyFromDeferred, bakaChat, ws, { flushStreaming: true });
      }
      if (fullReset || view === 'baka') {
        syncBakaAssets(known, ws, fullReset);
      }
    }, fullReset);
  };

  let completedOlderScanKey: string | null = null;
  const clearInspectorAssetIndex = () => {
    completedOlderScanKey = null;
    clearStreamingFlushTimer();
    deferredStreamingRows.clear();
    indexedRowCoverage.clear();
    workerReportsByTurn.clear();
    turnFallbackPositions.clear();
    bakaTurnReportState.clear();
    assetIndex.clear();
    assetSourceOrder.clear();
    nextAssetSourceOrder = 0;
    indexedHistoryRef = null;
    indexedBakaView = null;
    indexedWorkspace = undefined;
    assetsScanError.set('');
    inspectorLinks.set([]);
  };

  effect(() => {
    if (!inspectorOpen()) {
      clearStreamingFlushTimer();
      deferredStreamingRows.clear();
      if (!untracked(inspectorMounted)) clearInspectorAssetIndex();
      return;
    }
    if (!inspectorVisible()) {
      clearStreamingFlushTimer();
      return;
    }
    const known = historyRows();
    const view = stableBakaView();
    const ws = workspace() || undefined;
    const modeChanged = indexedBakaView !== view || indexedWorkspace !== ws;
    if (modeChanged || indexedHistoryRef !== known) {
      untracked(() => syncWindowIntoAssetIndex(modeChanged));
    } else if (deferredStreamingRows.size > 0 && streamingFlushTimer === undefined) {
      scheduleStreamingFlush();
    }
  });

  effect(() => {
    if (!inspectorOpen() || !inspectorVisible()) return;
    const activeTurn = runTurn();
    untracked(() => flushDeferredStreamingRows(activeTurn));
  });

  effect(() => {
    if (!inspectorOpen() || !inspectorVisible() || stableBakaView() !== 'baka') return;
    void stableBakaTurns();
    void olderScanComplete();
    untracked(() => {
      commitAssetIndexBatch(() => {
        syncBakaAssets(historyRows(), workspace() || undefined);
      });
    });
  });

  effect(() => {
    if (!inspectorOpen()) {
      completedOlderScanKey = null;
      olderScanComplete.set(false);
      return;
    }
    if (!inspectorVisible()) return;
    const view = stableBakaView();
    const ws = workspace() || undefined;
    if (view === 'unknown') return;
    const scanKey = `${view}\0${ws ?? ''}`;
    if (completedOlderScanKey === scanKey) return;
    let current = true;
    olderScanComplete.set(false);
    assetsScanError.set('');
    cleanup(() => {
      current = false;
      if (completedOlderScanKey !== scanKey) olderScanComplete.set(false);
    });
    void (async () => {
      const bakaChat = view !== 'ordinary';
      const pendingScanRows = new Map<string, Row>();
      const scanPublisher = createScanPublishScheduler(assetIndex, {
        throttleMs: SCAN_PUBLISH_THROTTLE_MS,
        onPublish: (links) => inspectorLinks.set(links),
        isActive: () => current,
      });
      let position: HistoryPosition = { kind: 'tail' };
      let fence: number | null = null;
      try {
        for (;;) {
          const page = await history(fence, position, 'chat');
          if (!current) return;
          fence = page.through;
          const foldedAffectedBakaTurns = new Set<string>();
          for (const chunk of page.chunks) {
            const chunkTurn = historyTurnKey(chunk);
            recordTurnFallback(chunkTurn, chunk.position, fence, chunk.field);
            if (view === 'baka' && (chunk.work || chunk.foldedWork)) {
              const foldedSummaries = extractFoldedWorkerReportSummaries({
                key: historyRowKey(chunk.position, chunk.work ? 'work' : chunk.field),
                metadataThrough: fence,
                work: chunk.work,
                foldedWork: chunk.foldedWork,
              });
              const updatedTurn = recordWorkerReportSummaries(chunkTurn, foldedSummaries);
              if (updatedTurn !== undefined) foldedAffectedBakaTurns.add(updatedTurn);
            }
          }
          const pageChanged = mergeHistoryPage(
            page.chunks.filter(
              (chunk) =>
                (chunk.role === 'user' || chunk.role === 'assistant') &&
                chunk.field === 'body' &&
                !chunk.tool &&
                !chunk.work &&
                !chunk.sourceCitation,
            ),
            (key) => pendingScanRows.get(key),
            true,
            fence,
          );
          const pageReady: Row[] = [];
          for (const row of pageChanged) {
            if (rowTextCoverage(row).complete) {
              pendingScanRows.delete(row.key);
              pageReady.push(row);
            } else {
              pendingScanRows.set(row.key, row);
            }
          }
          if (pageReady.length > 0 || foldedAffectedBakaTurns.size > 0) {
            const affectedBakaTurns = new Set<string>(foldedAffectedBakaTurns);
            assetIndex.batch(
              () => {
                if (pageReady.length > 0) {
                  upsertRowsIntoAssetIndex(pageReady, bakaChat, ws, { affectedBakaTurns });
                }
                if (view === 'baka' && affectedBakaTurns.size > 0) {
                  const known = historyRows();
                  const coverage = buildBakaWindowCoverage(known);
                  for (const turn of affectedBakaTurns) {
                    const messages = baka.forTurn(turn);
                    if (messages.length > 0) {
                      syncBakaTurn(turn, messages, known, ws, coverage);
                    }
                  }
                }
              },
              { deferPublish: true },
            );
            scanPublisher.afterPage();
          }
          if (page.before === null) break;
          position = { kind: 'before', cursor: page.before };
        }
        if (!current) return;
        const leftovers = [...pendingScanRows.values()];
        pendingScanRows.clear();
        const known = historyRows();
        if (leftovers.length > 0) {
          assetIndex.batch(
            () => {
              upsertRowsIntoAssetIndex(leftovers, bakaChat, ws);
            },
            { deferPublish: true },
          );
        }
        completedOlderScanKey = scanKey;
        olderScanComplete.set(true);
        if (view === 'baka') {
          assetIndex.batch(
            () => {
              syncBakaAssets(known, ws);
            },
            { deferPublish: true },
          );
        }
      } finally {
        scanPublisher.finish();
      }
    })().catch((reason) => {
      if (!current || isObservationCancelled(reason)) return;
      assetsScanError.set(errorText(reason, 'Could not load conversation history.'));
      report(reason);
    });
  });

  const openHistoryAttachment = (link: SessionLink, restoreFocus: () => boolean) => {
    const att = link.historyAttachment;
    if (!att) return;
    const source = {
      kind: 'history' as const,
      through: att.through,
      position: { ...att.position },
      attachmentIndex: att.attachmentIndex,
    };
    if (isPreviewableHistoryImageMime(att.mimeType)) {
      const read = { sessionId: link.targetSessionId, offset: 0, source };
      props.previewImage({
        source: { kind: 'attachment-image', read },
        uri: host.assetUri(immutableAsset('attachment-image', read)),
        width: 0,
        height: 0,
        restoreFocus,
      });
      return;
    }
    props.openAttachment?.({
      sessionId: link.targetSessionId,
      source,
      name: att.name,
      restoreFocus,
    });
  };

  const jumpToAsset = (link: SessionLink) => {
    if (!alive) return;
    const anchor = link.latestAnchor;
    const isFloating = panel()?.floating() ?? floatingInspector();
    const scanDone = olderScanComplete();
    const notifyUnavailable = () => {
      toast.show({
        id: 'session-assets.jump-unavailable',
        tone: 'info',
        message: scanDone
          ? tr('The original message is not available in this conversation.')
          : tr('Original message is not yet loaded.'),
      });
    };

    if (anchor.sourceKind === 'baka') {
      const turnId = anchor.turnId;
      const navItem = turnId
        ? navigationItems().find((item) => item.turnKey === turnId)
        : undefined;
      // Read fallback positions before closing a floating inspector, whose cleanup clears them synchronously.
      const turnFallback = turnId ? turnFallbackPositions.get(turnId) : undefined;
      const resolved = resolveBakaTurnJumpTarget({
        anchor,
        loadedEntryKeys: displayKeys(),
        hasLandmark: navItem !== undefined,
        turnFallback,
        defaultThrough: latestKnown,
      });
      if (resolved.kind === 'unavailable') {
        notifyUnavailable();
        return;
      }
      cancelPendingRestore();
      cancelNavigation();
      cancelPlacing();
      turnToc.cancelPendingJump();
      const seq = ++assetJumpSeq;
      const isCurrent = () => alive && seq === assetJumpSeq;
      if (isFloating) setInspectorOpen(false);
      reading.set('chat');
      if (resolved.kind === 'loaded') {
        showAnchor(resolved.entryKey, true);
        return;
      }
      if (resolved.kind === 'landmark' && navItem) {
        const navPromise = navigateTurn(navItem, 'select', undefined, resolved.entryKey);
        const navSeq = assetJumpSeq;
        void navPromise.catch((reason) => {
          if (alive && navSeq === assetJumpSeq) report(reason);
        });
        return;
      }
      if (resolved.kind === 'fallback') {
        const { fallback } = resolved;
        const target: HistoryNavigation = {
          kind: 'message',
          anchor: { messageId: '', position: fallback.position, through: fallback.through },
        };
        const destination = {
          position: {
            kind: 'row' as const,
            position: fallback.position,
            field: fallback.field,
          },
          explicit: true,
          failed: false,
        };
        historyDestination = destination;
        navigation.set(target);
        void resetHistory(
          { kind: 'row', position: fallback.position, field: fallback.field },
          fallback.through,
          (page) => {
            if (!page.chunks.some((chunk) => historyTurnKey(chunk) === resolved.turnId))
              throw new UiError('This turn is no longer available.');
          },
          () => navigation() === target && isCurrent(),
          'conversation',
        )
          .then((opened) => {
            if (!opened || !isCurrent() || navigation() !== target) return;
            if (!showAnchor(resolved.entryKey, true)) scrollToTurn(resolved.turnId);
          })
          .catch((reason) => {
            if (historyDestination === destination) destination.failed = true;
            if (isCurrent() && navigation() === target) report(reason);
          })
          .finally(() => {
            if (navigation() === target) navigation.set(null);
          });
      }
      return;
    }

    const loaded =
      (anchor.rowId ? historyRows().byId.get(anchor.rowId) : undefined) ??
      historyRows().byKey.get(anchor.sourceKey);
    if (!loaded && !anchor.position) {
      notifyUnavailable();
      return;
    }
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    turnToc.cancelPendingJump();
    const seq = ++assetJumpSeq;
    const isCurrent = () => alive && seq === assetJumpSeq;
    if (isFloating) setInspectorOpen(false);
    if (loaded) {
      if (reading() === 'chat' && showAnchor(anchor.entryKey, true)) return;
      try {
        revealRow(loaded);
        showAnchor(anchor.entryKey, true);
      } catch (reason) {
        report(reason);
      }
      return;
    }
    if (anchor.position && anchor.messageId) {
      void reveal(
        {
          messageId: anchor.messageId,
          position: anchor.position,
          through: anchor.through ?? latestKnown,
        },
        isCurrent,
      )
        .then(() => {
          if (isCurrent()) showAnchor(anchor.entryKey, true);
        })
        .catch(() => {});
      return;
    }
    if (anchor.position) {
      const targetPosition = anchor.position;
      const through = anchor.through ?? latestKnown;
      const target: HistoryNavigation = {
        kind: 'message',
        anchor: { messageId: '', position: targetPosition, through },
      };
      const destination = {
        position: { kind: 'row' as const, position: targetPosition, field: 'body' as const },
        explicit: true,
        failed: false,
      };
      historyDestination = destination;
      navigation.set(target);
      void resetHistory(
        { kind: 'row', position: targetPosition, field: 'body' },
        through,
        (page) => {
          if (
            !page.chunks.some(
              (chunk) =>
                chunk.field === 'body' &&
                chunk.offset === 0 &&
                sameHistoryRow(chunk.position, targetPosition),
            )
          )
            throw new UiError('The original message could not be verified.');
        },
        () => navigation() === target && isCurrent(),
        'conversation',
      )
        .then((opened) => {
          if (!opened || !isCurrent() || navigation() !== target) return;
          const row = rows().find(
            (candidate) =>
              candidate.field === 'body' &&
              candidate.position &&
              sameHistoryRow(candidate.position, targetPosition),
          );
          if (!row) return;
          revealRow(row);
          showAnchor(anchor.entryKey, true);
        })
        .catch((reason) => {
          if (historyDestination === destination) destination.failed = true;
          if (isCurrent() && navigation() === target) report(reason);
        })
        .finally(() => {
          if (navigation() === target) navigation.set(null);
        });
    }
  };

  const bakaOpenChoices = computed<readonly BakaOpenChoiceLike[]>(
    () => props.bakaOpenChoices?.() ?? [],
  );
  const highlightedChoiceKey = signal<string | null>(null);
  const lastFocusedChoiceKey = signal<string | null>(null);
  let choiceHighlightTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(choiceHighlightTimer));
  const flashChoiceCard = (key: string) => {
    clearTimeout(choiceHighlightTimer);
    highlightedChoiceKey.set(key);
    choiceHighlightTimer = setTimeout(() => {
      if (alive && highlightedChoiceKey() === key) highlightedChoiceKey.set(null);
    }, 1400);
  };

  const choiceCardNodes = new Map<string, ViewRef>();
  const localBakaReadThrough = signal(0);
  const bakaReadThrough = computed(() => Math.max(localBakaReadThrough(), baka.readThrough()));
  const unreadWorker = computed(() =>
    bakaView() === 'baka' ? nextWorkerReply(stableBakaTurns(), bakaReadThrough()) : undefined,
  );
  const choiceCardNodesVersion = signal(0);
  const choiceScrollTick = signal(0);
  const measuredChoicePlacement = signal<ReadonlyMap<string, BakaChoiceViewportPlacement>>(
    new Map(),
  );
  let choiceMeasureSeq = 0;
  let choiceMeasureTimer: ReturnType<typeof setTimeout> | undefined;
  let lastChoiceMeasureAt = 0;
  let choiceJumpSeq = 0;
  let pendingChoiceCardRefine: { readonly cardKey: string; readonly seq: number } | null = null;
  let choiceRefineTimer: ReturnType<typeof setTimeout> | undefined;
  let pendingChatChoiceJump: {
    readonly entryKey: string;
    readonly cardKey: string;
    readonly seq: number;
  } | null = null;
  let pendingChatChoiceJumpTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => {
    clearTimeout(choiceMeasureTimer);
    clearTimeout(choiceRefineTimer);
    clearTimeout(pendingChatChoiceJumpTimer);
  });

  const cancelPendingChoiceJump = () => {
    pendingChoiceCardRefine = null;
    pendingChatChoiceJump = null;
    clearTimeout(choiceRefineTimer);
    clearTimeout(pendingChatChoiceJumpTimer);
  };

  const measureAndScrollChoiceCard = async (
    cardNode: ViewRef,
    cardKey: string,
    seq: number,
    fallbackIndex: number | null,
  ) => {
    if (!alive || seq !== choiceJumpSeq || !list || platform.idiom === 'terminal') return;
    const [viewportBounds, cardBounds] = await Promise.all([
      list.measure().catch(() => null),
      cardNode.measure().catch(() => null),
    ]);
    if (!alive || seq !== choiceJumpSeq || !list) return;
    const viewport = viewportBounds && historyViewport(viewportBounds);
    const offset =
      viewport && cardBounds
        ? computeChoiceScrollOffset({
            currentOffset: historyEnd.offset,
            maxOffset: historyLayoutMeasured ? historyEnd.maxOffset : null,
            viewportTop: viewport.top,
            viewportHeight: viewport.height,
            cardTop: cardBounds.pagePosition.y,
          })
        : null;
    if (offset !== null) {
      const alreadyVisible =
        fallbackIndex === null &&
        viewport !== null &&
        cardBounds !== null &&
        isChoiceCardRectVisible(
          { top: cardBounds.pagePosition.y, height: cardBounds.bounds.size.height },
          viewport,
        );
      if (!alreadyVisible || Math.abs(offset - historyEnd.offset) > 8) {
        historyScrollInput = 'idle';
        list.scrollToOffset({ offset, animated: !reduceMotion() });
      }
      flashChoiceCard(cardKey);
      scheduleChoiceVisibilityMeasure();
      return;
    }
    if (fallbackIndex !== null && fallbackIndex >= 0) {
      historyScrollInput = 'idle';
      list.scrollToIndex({
        index: fallbackIndex,
        viewPosition: 0.25,
        viewOffset: 12,
        animated: !reduceMotion(),
      });
      flashChoiceCard(cardKey);
      scheduleChoiceVisibilityMeasure();
    }
  };

  const registerChoiceCardRef = (key: string, node: ViewRef | null, previous?: ViewRef | null) => {
    if (node) {
      choiceCardNodes.set(key, node);
      if (
        pendingChoiceCardRefine !== null &&
        pendingChoiceCardRefine.cardKey === key &&
        pendingChoiceCardRefine.seq === choiceJumpSeq
      ) {
        const refine = pendingChoiceCardRefine;
        pendingChoiceCardRefine = null;
        clearTimeout(choiceRefineTimer);
        choiceRefineTimer = setTimeout(() => {
          void measureAndScrollChoiceCard(node, refine.cardKey, refine.seq, null);
        }, 40);
      }
    } else if (!previous || choiceCardNodes.get(key) === previous) {
      choiceCardNodes.delete(key);
    }
    choiceCardNodesVersion.set(untracked(choiceCardNodesVersion) + 1);
  };

  const runChoiceVisibilityMeasure = () => {
    if (!alive || !list || platform.idiom === 'terminal') return;
    if (untracked(reading) !== 'chat') {
      if (untracked(measuredChoicePlacement).size > 0) {
        measuredChoicePlacement.set(new Map());
      }
      return;
    }
    const open = untracked(bakaOpenChoices).filter((item) => !item.choices.resolution);
    const pending = untracked(unreadWorker);
    if (open.length === 0 && !pending) {
      if (untracked(measuredChoicePlacement).size > 0) {
        measuredChoicePlacement.set(new Map());
      }
      return;
    }
    const visible = untracked(visibleRows);
    const targets: Array<{ key: string; node: ViewRef }> = [];
    // A single visible turn can contain multiple long results. Reuse the throttled
    // card measurement to acknowledge only the worker message actually on screen.
    if (pending?.turnId && visible.has(bakaTurnRowKey(pending.turnId))) {
      const node = bakaMessageNodes.get(pending.sequence);
      if (node) targets.push({ key: `worker/${pending.sequence}`, node });
    }
    for (const item of open) {
      const turnId = item.turnId?.trim();
      if (!turnId || !visible.has(bakaChoiceEntryKey(turnId))) continue;
      const key = bakaChoiceItemKey(item.sequence, item.choices.id);
      const node = choiceCardNodes.get(key);
      if (node) targets.push({ key, node });
    }
    if (targets.length === 0) {
      if (untracked(measuredChoicePlacement).size > 0) {
        measuredChoicePlacement.set(new Map());
      }
      return;
    }
    const seq = ++choiceMeasureSeq;
    lastChoiceMeasureAt = Date.now();
    void Promise.all([
      list.measure().catch(() => null),
      ...targets.map((target) => target.node.measure().catch(() => null)),
    ]).then(([viewportBounds, ...cardBounds]) => {
      if (!alive || seq !== choiceMeasureSeq || !viewportBounds) return;
      const viewportRect = historyViewport(viewportBounds);
      const next = new Map<string, BakaChoiceViewportPlacement>();
      for (let i = 0; i < targets.length; i += 1) {
        const bounds = cardBounds[i];
        if (!bounds) continue;
        next.set(
          targets[i]!.key,
          classifyChoiceCardViewportPlacement(
            { top: bounds.pagePosition.y, height: bounds.bounds.size.height },
            viewportRect,
          ),
        );
      }
      const prev = untracked(measuredChoicePlacement);
      let changed = prev.size !== next.size;
      if (!changed) {
        for (const [k, v] of next) {
          if (prev.get(k) !== v) {
            changed = true;
            break;
          }
        }
      }
      if (changed) measuredChoicePlacement.set(next);
    });
  };

  const scheduleChoiceVisibilityMeasure = () => {
    if (!alive || platform.idiom === 'terminal') return;
    const elapsed = Date.now() - lastChoiceMeasureAt;
    clearTimeout(choiceMeasureTimer);
    if (elapsed >= 80) {
      runChoiceVisibilityMeasure();
      // Follow up once more after layout/scroll settles so rapid wheel inertia lands cleanly.
      choiceMeasureTimer = setTimeout(runChoiceVisibilityMeasure, 96);
    } else {
      choiceMeasureTimer = setTimeout(runChoiceVisibilityMeasure, 80 - elapsed);
    }
  };

  effect(() => {
    bakaOpenChoices();
    visibleRows();
    readingSize();
    reading();
    choiceCardNodesVersion();
    unreadWorker();
    choiceScrollTick();
    scheduleChoiceVisibilityMeasure();
  });

  const orderedDisplayKeys = computed<readonly string[]>(() => displayKeys());
  const loadedEntryKeySet = computed<ReadonlySet<string>>(() => new Set(orderedDisplayKeys()));
  const orderedChoiceTurnKeys = computed<readonly string[] | undefined>(() => {
    const win = historyWindow();
    if (!win || win.after === null) return undefined;
    return navigationItems().map((item) => item.turnKey);
  });
  const loadedChoiceWindowBounds = computed<{
    readonly loadedTurnKeys: ReadonlySet<string>;
    readonly sequenceRange: readonly [number, number] | null;
    readonly timeRange: readonly [number, number] | null;
  } | null>(() => {
    const win = historyWindow();
    if (!win || win.after === null) return null;
    const keys = orderedDisplayKeys();
    const loadedTurnKeys = new Set<string>();
    let minSeq = Infinity;
    let maxSeq = -Infinity;
    let minAt = Infinity;
    let maxAt = -Infinity;
    for (const key of keys) {
      const entry = displayEntry(key);
      if (!entry) continue;
      const turn = turnOf(entry);
      if (turn) loadedTurnKeys.add(turn);
      if (entry.kind === 'baka') {
        for (const msg of baka.forTurn(entry.turnId)) {
          if (msg.sequence < minSeq) minSeq = msg.sequence;
          if (msg.sequence > maxSeq) maxSeq = msg.sequence;
          if (msg.at < minAt) minAt = msg.at;
          if (msg.at > maxAt) maxAt = msg.at;
        }
      } else {
        const at = entryAccess.time(entry);
        if (at !== undefined) {
          if (at < minAt) minAt = at;
          if (at > maxAt) maxAt = at;
        }
      }
    }
    return {
      loadedTurnKeys,
      sequenceRange: Number.isFinite(minSeq) ? [minSeq, maxSeq] : null,
      timeRange: Number.isFinite(minAt) ? [minAt, maxAt] : null,
    };
  });
  const bakaChoiceVisibility = computed<BakaChoiceVisibilitySnapshot>(() => {
    const win = historyWindow();
    const hasNewerHistory = win !== null && win.after !== null;
    const bounds = hasNewerHistory ? loadedChoiceWindowBounds() : null;
    return {
      inChatView: reading() === 'chat',
      loadedEntryKeys: loadedEntryKeySet(),
      visibleRowKeys: visibleRows(),
      orderedEntryKeys: orderedDisplayKeys(),
      hasNewerHistory,
      hasOlderHistory: win === null ? true : win.before !== null,
      orderedTurnKeys: hasNewerHistory ? orderedChoiceTurnKeys() : undefined,
      loadedTurnKeys: bounds?.loadedTurnKeys,
      loadedSequenceRange: bounds?.sequenceRange ?? null,
      loadedTimeRange: bounds?.timeRange ?? null,
      measuredCardPlacement: platform.idiom === 'terminal' ? undefined : measuredChoicePlacement(),
    };
  });

  const dismissAllBakaChoices = async (): Promise<BakaChoiceDismissAllResult> => {
    if (!alive || formerBaka()) {
      return {
        total: 0,
        dismissed: 0,
        alreadyResolved: 0,
        failed: 0,
        firstError: null,
      };
    }
    const result = await dismissAllBakaChoicesCore({
      sessionId,
      openChoices: untracked(bakaOpenChoices),
      dispatcher: bakaChoiceActions,
      onSettled: (item, resolution) => {
        if (!alive) return;
        patchBakaChoiceSettlement(item.sequence, item.choices.id, resolution, item.turnId ?? null);
      },
    });
    if (alive && result.failed > 0) {
      report(result.firstError, 'Could not submit your decision. Try again.');
    }
    return result;
  };

  const scrollToLoadedChoice = (entryKey: string, cardKey: string, seq: number): boolean => {
    const index = displayKeys().indexOf(entryKey);
    if (index < 0 || !list) return false;
    historyScrollInput = 'idle';
    batch(() => {
      historyFollowPaused.set(true);
      innerReader.set(null);
    });
    if (platform.idiom !== 'terminal') {
      const cardNode = choiceCardNodes.get(cardKey);
      if (cardNode) {
        pendingChoiceCardRefine = null;
        void measureAndScrollChoiceCard(cardNode, cardKey, seq, index);
        flashChoiceCard(cardKey);
        return true;
      }
      pendingChoiceCardRefine = { cardKey, seq };
    }
    list.scrollToIndex({
      index,
      viewPosition: 0.25,
      viewOffset: platform.idiom === 'terminal' ? 0 : 12,
      animated: !reduceMotion(),
    });
    flashChoiceCard(cardKey);
    scheduleChoiceVisibilityMeasure();
    return true;
  };

  const flushPendingChatChoiceJump = () => {
    if (pendingChatChoiceJump === null || reading() !== 'chat') return;
    const pending = pendingChatChoiceJump;
    pendingChatChoiceJump = null;
    clearTimeout(pendingChatChoiceJumpTimer);
    if (!alive || pending.seq !== choiceJumpSeq) return;
    scrollToLoadedChoice(pending.entryKey, pending.cardKey, pending.seq);
  };

  const jumpToBakaChoice = async (choice: BakaOpenChoiceLike): Promise<void> => {
    if (!alive) return;
    const cardKey = bakaChoiceItemKey(choice.sequence, choice.choices.id);
    lastFocusedChoiceKey.set(cardKey);
    const seq = ++choiceJumpSeq;
    const isCurrent = () => alive && seq === choiceJumpSeq;
    cancelPendingChoiceJump();
    cancelPendingRestore();
    cancelNavigation();
    cancelPlacing();
    turnToc.cancelPendingJump();
    const switchingFromTrajectory = reading() !== 'chat';
    if (switchingFromTrajectory) reading.set('chat');

    const turnId = choice.turnId?.trim();
    if (!turnId) return;
    const entryKey = bakaChoiceEntryKey(turnId);

    if (displayKeys().includes(entryKey)) {
      if (switchingFromTrajectory) {
        pendingChatChoiceJump = { entryKey, cardKey, seq };
        clearTimeout(pendingChatChoiceJumpTimer);
        pendingChatChoiceJumpTimer = setTimeout(flushPendingChatChoiceJump, 32);
        return;
      }
      if (scrollToLoadedChoice(entryKey, cardKey, seq)) return;
    }

    const navItem = navigationItems().find((item) => item.turnKey === turnId);
    if (navItem) {
      await navigateTurn(navItem, 'select', undefined, entryKey).catch(report);
      if (!isCurrent()) return;
      if (!scrollToLoadedChoice(entryKey, cardKey, seq)) {
        scrollToTurn(turnId);
        flashChoiceCard(cardKey);
      }
      return;
    }

    const turnFallback = turnFallbackPositions.get(turnId);
    if (turnFallback) {
      const target: HistoryNavigation = {
        kind: 'message',
        anchor: {
          messageId: '',
          position: turnFallback.position,
          through: turnFallback.through,
        },
      };
      const destination = {
        position: {
          kind: 'row' as const,
          position: turnFallback.position,
          field: turnFallback.field,
        },
        explicit: true,
        failed: false,
      };
      historyDestination = destination;
      navigation.set(target);
      try {
        const opened = await resetHistory(
          { kind: 'row', position: turnFallback.position, field: turnFallback.field },
          turnFallback.through,
          (page) => {
            if (!page.chunks.some((chunk) => historyTurnKey(chunk) === turnId))
              throw new UiError('This turn is no longer available.');
          },
          () => navigation() === target && isCurrent(),
          'conversation',
        );
        if (!opened || !isCurrent() || navigation() !== target) return;
        if (!scrollToLoadedChoice(entryKey, cardKey, seq)) {
          scrollToTurn(turnId);
          flashChoiceCard(cardKey);
        }
      } catch (reason) {
        if (historyDestination === destination) destination.failed = true;
        if (isCurrent() && navigation() === target) report(reason);
      } finally {
        if (navigation() === target) navigation.set(null);
      }
      return;
    }

    const maxPages = 24;
    for (let i = 0; i < maxPages && isCurrent(); i += 1) {
      if (!historyWindow()?.before) break;
      const loaded = await loadOlder();
      if (!loaded || !isCurrent()) break;
      if (scrollToLoadedChoice(entryKey, cardKey, seq)) return;
    }
    for (let i = 0; i < maxPages && isCurrent(); i += 1) {
      if (!historyWindow()?.after) break;
      const loaded = await loadNewer();
      if (!loaded || !isCurrent()) break;
      if (scrollToLoadedChoice(entryKey, cardKey, seq)) return;
    }
    if (!isCurrent()) return;
    toast.show({
      id: 'baka-choice.jump-unavailable',
      tone: 'info',
      message: tr('Original message is not yet loaded.'),
    });
  };

  const inspectorTab = signal<InspectorTab>('assets');
  const selectedSourceKey = signal<string | null>(null);
  const inspectorSources = () => {
    const key = selectedSourceKey();
    if (key === null) return latestAnswerSources();
    const item = displayEntry(key);
    return (item?.kind === 'row' || item?.kind === 'sources') && item.sources ? item.sources : [];
  };
  const isAnswerSourcesOpen = (key: string) => {
    if (!inspectorOpen() || inspectorTab() !== 'assets') return false;
    const selectedKey = selectedSourceKey();
    if (selectedKey !== null) return selectedKey === key;
    const item = displayEntry(key);
    if (item?.kind !== 'row' && item?.kind !== 'sources') return false;
    return Boolean(item.sources?.length) && item.sources === latestAnswerSources();
  };
  const openAnswerSources = (key: string) => {
    const item = displayEntry(key);
    if (item?.kind !== 'row' && item?.kind !== 'sources') return;
    if (isAnswerSourcesOpen(key)) {
      selectedSourceKey.set(null);
      setInspectorOpen(false);
      return;
    }
    selectedSourceKey.set(item.sources === latestAnswerSources() ? null : key);
    assetsFocusTick.set(assetsFocusTick() + 1);
    setInspectorOpen(true);
  };
  const inspectorSideBySide = signal(false);
  const inspectorWidth = 284;
  const floatingInspector = () => !panel() && inspectorOpen() && !inspectorSideBySide();
  type OrderedExportableItem =
    | { kind: 'row'; rowId: string; row: Row }
    | { kind: 'baka'; message: BakaTranscriptMessage };
  const isExportableConversationRow = (row: Row) =>
    isHistoryRowExportable(row, {
      allowAssistant: isReplyWithActions(row) && Boolean(row.position),
    });
  // Reading liveRows() inside a computed would re-run on every streaming delta;
  // check persisted history first so selecting historical rows never subscribes to liveRows().
  const countSelectedConversationExportables = (selectedIds: ReadonlySet<string>): number => {
    if (selectedIds.size === 0 || reading() !== 'chat') return 0;
    const durable = historyRows().byId;
    let count = 0;
    let hasBakaSelection = false;
    for (const id of selectedIds) {
      const rowId = parseHistorySelectionId(id);
      if (rowId !== null) {
        if (displayEntry(rowId)?.kind !== 'row') continue;
        const row =
          durable.get(rowId) ??
          shownPending().find((candidate) => stableRowId(candidate) === rowId) ??
          liveRows().byId.get(rowId);
        if (row && isExportableConversationRow(row)) count += 1;
      } else if (parseBakaSelectionId(id) !== null) {
        hasBakaSelection = true;
      }
    }
    if (hasBakaSelection) {
      for (const [turnId, messages] of baka.turns()) {
        if (displayEntry(`baka/${turnId}`)?.kind !== 'baka') continue;
        for (const message of messages) {
          if (
            selectedIds.has(bakaSelectionId(message.sequence)) &&
            isBakaMessageExportable(message)
          ) {
            count += 1;
          }
        }
      }
    }
    return count;
  };
  const collectSelectedConversationItems = (
    selectedIds: ReadonlySet<string>,
  ): OrderedExportableItem[] => {
    if (selectedIds.size === 0 || reading() !== 'chat') return [];
    const seen = new Set<string>();
    const chosen: OrderedExportableItem[] = [];
    for (const entries of displaySections()) {
      for (const entry of entries) {
        if (entry.kind === 'row') {
          const id = historySelectionId(entry.rowId);
          if (!selectedIds.has(id) || seen.has(id)) continue;
          const row = currentRow(entry.rowId);
          if (!row || !isExportableConversationRow(row)) continue;
          seen.add(id);
          chosen.push({ kind: 'row', rowId: entry.rowId, row });
        } else if (entry.kind === 'baka') {
          for (const message of baka.forTurn(entry.turnId)) {
            const id = bakaSelectionId(message.sequence);
            if (!selectedIds.has(id) || seen.has(id) || !isBakaMessageExportable(message)) continue;
            seen.add(id);
            chosen.push({ kind: 'baka', message });
          }
        }
        if (seen.size === selectedIds.size) return chosen;
      }
    }
    return chosen;
  };
  const batchExport = createMessageBatchExportController({
    focused,
    canSelect: () => props.visible() && reading() === 'chat',
    canHandleEscape: () => !hasOpenModalSurface() && !floatingInspector(),
    countSelected: countSelectedConversationExportables,
    resolveMessages: async (selectedIds, stillAlive) => {
      const chosen = collectSelectedConversationItems(selectedIds);
      if (chosen.length === 0) return null;
      const conversationTitle = displayTitle() ?? undefined;
      const resolved: ExportMessage[] = [];
      for (const item of chosen) {
        if (!stillAlive()) return null;
        if (item.kind === 'baka') {
          resolved.push(
            exportMessageFromBakaMessage(item.message, {
              bakaLabel: tr('Baka'),
              conversationTitle,
            }),
          );
        } else {
          const message = await resolveHistoryRowExportMessage(host, item.row, {
            sessionId,
            ownerKey: item.rowId,
            through: latestKnown,
            conversationTitle,
            current: stillAlive,
          });
          if (!message) return null;
          resolved.push(message);
        }
      }
      return resolved;
    },
    conversationTitle: () => displayTitle() ?? undefined,
  });

  type DurableFindTarget =
    | {
        kind: 'history';
        position: HistoryRowAddress;
        field: 'body' | 'thinking' | 'failure_message';
        through: number;
      }
    | {
        kind: 'baka';
        turnId: string;
        sequence: number;
        at: number;
      };
  type DurableBakaHit = {
    readonly turnId: string;
    readonly sequence: number;
    readonly at: number;
  };
  const durableSearchHits = signal<readonly AgentHistoryMatch[]>([]);
  const durableBakaHits = signal<readonly DurableBakaHit[]>([]);
  const durableSearchThrough = signal(0);
  const durableSearching = signal(false);
  const durableHasMore = signal(false);
  const durableSearchFailed = signal(false);
  let durableSearchSeq = 0;
  let durableSearchKey: string | null = null;
  let durableSearchQuery: string | null = null;
  let durableNextAfter: HistoryRowAddress | null = null;
  let durableBakaNextBefore: number | null = null;
  let durableBakaInitialized = false;
  let durableHistoryDone = false;
  let durableSearchTimer: ReturnType<typeof setTimeout> | undefined;
  const STREAM_FIND_THROTTLE_MS = 150;
  const rowSegmentCache = new RowFindSegmentCache();
  const streamingFindTick = signal(0);
  let streamingFindTimer: ReturnType<typeof setTimeout> | undefined;
  const scheduleStreamingFind = (delayMs: number) => {
    if (!alive || streamingFindTimer !== undefined) return;
    streamingFindTimer = setTimeout(
      () => {
        streamingFindTimer = undefined;
        if (alive) streamingFindTick.set(streamingFindTick() + 1);
      },
      Math.max(16, delayMs),
    );
  };
  cleanup(() => {
    durableSearchSeq += 1;
    if (durableSearchTimer !== undefined) {
      clearTimeout(durableSearchTimer);
      durableSearchTimer = undefined;
    }
    if (streamingFindTimer !== undefined) {
      clearTimeout(streamingFindTimer);
      streamingFindTimer = undefined;
    }
    rowSegmentCache.clear();
  });

  const collectMarkdownSegments = (
    entryKey: string,
    ownerKey: string,
    rowId: string | undefined,
    text: string,
    streaming: boolean,
    interactive: boolean,
    useRoomInvitations: boolean,
    query: string,
    mode: FindMatchMode,
    terms: readonly string[] | undefined,
    plainTextCache: BoundedPlainTextCache,
    out: SearchableSegment[],
    keyPrefix = '',
  ) => {
    const baseParts = interactive
      ? splitSpecMarkdown(text)
      : [{ kind: 'markdown' as const, key: 'markdown', text, start: 0 }];
    const parts =
      useRoomInvitations && text.includes('maka://room-invite/v1?')
        ? withRoomInvitations(baseParts)
        : baseParts;
    for (const seg of parts) {
      if (seg.kind !== 'markdown' || !seg.text) continue;
      const cacheKey = `${interactive ? '1' : '0'}\0${seg.text}`;
      const plain = plainTextCache.getOrCompute(cacheKey, !streaming, () =>
        TextView.plainText(
          TextView.parse(
            seg.text,
            { streaming: interactive && streaming, preserveLineBreaks: true },
            interactive ? markdownExtensions : [],
          ),
        ),
      );
      const ranges = findQueryRanges(plain, query, mode, terms);
      if (ranges.length > 0) {
        out.push({
          entryKey,
          ownerKey,
          rowId,
          segmentKey: `${keyPrefix}${seg.key}`,
          ranges,
        });
      }
    }
  };

  const collectRowFindSegments = (
    entryKey: string,
    row: Row,
    query: string,
    mode: FindMatchMode,
    terms: readonly string[] | undefined,
    plainTextCache: BoundedPlainTextCache,
    out: SearchableSegment[],
  ) => {
    if (
      !row.text ||
      row.tool ||
      row.role === 'tool_call' ||
      row.role === 'tool_result' ||
      row.role === 'compaction' ||
      row.sourceCitation
    ) {
      return;
    }
    if (row.role === 'user' && originLabel(row.origin) !== null) {
      return;
    }
    const rowId = stableRowId(row);
    if (row.role === 'failure') {
      const displayText = row.text.replace(/^[a-z]/, (letter) => letter.toUpperCase());
      const ranges = findQueryRanges(displayText, query, mode, terms);
      if (ranges.length > 0) {
        out.push({ entryKey, ownerKey: rowId, rowId, segmentKey: 'plain', ranges });
      }
      return;
    }
    const sourceMode = rowStates.get(rowId)?.sourceMode() ?? false;
    if (row.role === 'user' && !row.origin) {
      const pres = userMessagePresentation(row);
      if (pres.kind === 'markdown' && hasTextPrefix(row)) {
        collectMarkdownSegments(
          entryKey,
          rowId,
          rowId,
          row.text,
          false,
          false,
          true,
          query,
          mode,
          terms,
          plainTextCache,
          out,
        );
        return;
      }
      const visibleText = pres.kind === 'tokens' ? skillTokenVisibleText(pres.groups) : row.text;
      const ranges = findQueryRanges(visibleText, query, mode, terms);
      if (ranges.length > 0) {
        out.push({ entryKey, ownerKey: rowId, rowId, segmentKey: 'plain', ranges });
      }
      return;
    }
    if (row.role === 'user' && row.origin) {
      const isAgent =
        !(row.origin.kind === 'room' && row.origin.rootId) && senderSession(row.origin) !== null;
      if (isAgent && hasTextPrefix(row)) {
        const streaming = row.closedAt === null || Boolean(row.preview);
        collectMarkdownSegments(
          entryKey,
          rowId,
          rowId,
          row.text,
          streaming,
          true,
          true,
          query,
          mode,
          terms,
          plainTextCache,
          out,
        );
        return;
      }
      const ranges = findQueryRanges(row.text, query, mode, terms);
      if (ranges.length > 0) {
        out.push({ entryKey, ownerKey: rowId, rowId, segmentKey: 'plain', ranges });
      }
      return;
    }
    if (
      (row.role === 'assistant' && row.field === 'body') ||
      row.role === 'thinking' ||
      row.field === 'thinking'
    ) {
      if (!sourceMode && hasTextPrefix(row)) {
        const streaming = row.closedAt === null || Boolean(row.preview);
        collectMarkdownSegments(
          entryKey,
          rowId,
          rowId,
          row.text,
          streaming,
          true,
          true,
          query,
          mode,
          terms,
          plainTextCache,
          out,
        );
        return;
      }
    }
    const ranges = findQueryRanges(row.text, query, mode, terms);
    if (ranges.length > 0) {
      out.push({ entryKey, ownerKey: rowId, rowId, segmentKey: 'plain', ranges });
    }
  };

  type LocalSearchableItem =
    | { readonly kind: 'row'; readonly entryKey: string; readonly row: Row }
    | { readonly kind: 'baka'; readonly entryKey: string; readonly turnId: string };

  const EMPTY_INDEXED_HISTORY_KEYS: ReadonlySet<string> = new Set();
  const findIndexGate = signal(false);

  const locallySearchable = computed<{
    readonly items: readonly LocalSearchableItem[];
    readonly indexedHistoryKeys: ReadonlySet<string>;
  }>(() => {
    if (!findIndexGate()) {
      return { items: [], indexedHistoryKeys: EMPTY_INDEXED_HISTORY_KEYS };
    }
    const items: LocalSearchableItem[] = [];
    const indexedHistoryKeys = new Set<string>();
    const seenRowIds = new Set<string>();
    const pushRowItem = (entryKey: string, row: Row) => {
      if (row.work) return;
      const rowId = stableRowId(row);
      if (seenRowIds.has(rowId)) return;
      seenRowIds.add(rowId);
      items.push({ kind: 'row', entryKey, row });
      if (row.position && hasCompleteBody(row)) {
        indexedHistoryKeys.add(historyRowKey(row.position, row.field));
      }
    };
    const isOrdinary = ordinaryChat();
    for (const item of display()) {
      if (item.kind === 'row') {
        const row = currentRow(item.rowId);
        if (row) pushRowItem(item.key, row);
      } else if (item.kind === 'baka') {
        items.push({ kind: 'baka', entryKey: item.key, turnId: item.turnId });
      } else if (item.kind === 'process') {
        for (const member of item.group.members) {
          if (member.kind !== 'row') continue;
          const row = currentRow(member.rowId);
          if (row) pushRowItem(item.key, row);
        }
      } else if (isOrdinary && item.kind === 'summary') {
        const section = projectedSection(item.turnKey);
        const turn = section?.turns.get(item.turnKey);
        if (!section || !turn || turnExpanded(turn)) continue;
        for (const entry of section.entries) {
          if (entry.kind === 'process') {
            if (entry.turnKey !== item.turnKey) continue;
            for (const member of entry.members) {
              if (member.kind !== 'row') continue;
              const row = currentRow(member.rowId);
              if (row) pushRowItem(entry.key, row);
            }
          } else {
            const row = currentRow(entry.rowId);
            if (!row) continue;
            const rowTurn = historyTurnKey(row);
            const isFoldedProcessRow =
              entry.processTurnKey === item.turnKey && !turn.answerOutputIds.includes(entry.rowId);
            const isFoldedFailure = row.role === 'failure' && rowTurn === item.turnKey;
            if (!isFoldedProcessRow && !isFoldedFailure) continue;
            pushRowItem(entry.key, row);
          }
        }
      } else if (
        !isOrdinary &&
        (item.kind === 'summary' || item.kind === 'quietSummary' || item.kind === 'quietTurn')
      ) {
        const foldedTurnKeys = item.kind === 'quietSummary' ? item.turnKeys : [item.turnKey];
        for (const turnKey of foldedTurnKeys) {
          const section = projectedSection(turnKey);
          const turn = section?.turns.get(turnKey);
          if (!section || !turn) continue;
          if (item.kind === 'summary' && turnExpanded(turn)) continue;
          if (item.kind === 'quietTurn' && turnState(turnKey).expanded() === true) continue;
          for (const entry of section.entries) {
            if (entry.kind === 'process') {
              if (entry.turnKey !== turnKey) continue;
              for (const member of entry.members) {
                if (member.kind !== 'row') continue;
                const row = currentRow(member.rowId);
                if (row && !bakaChatHidesRow(row)) pushRowItem(entry.key, row);
              }
            } else {
              const row = currentRow(entry.rowId);
              if (!row || bakaChatHidesRow(row)) continue;
              const rowTurn = historyTurnKey(row);
              if (rowTurn !== turnKey && entry.processTurnKey !== turnKey) continue;
              pushRowItem(entry.key, row);
            }
          }
        }
      }
    }
    return { items, indexedHistoryKeys };
  });

  const isDurableHistoryHitLoaded = (
    hit: AgentHistoryMatch,
    byKey: ReadonlyMap<string, Row>,
    indexedKeys: ReadonlySet<string>,
  ): boolean => {
    if (hit.field !== 'body' && hit.field !== 'thinking' && hit.field !== 'failure_message') {
      return true;
    }
    const targetField = hit.field === 'thinking' ? 'thinking' : 'body';
    const key = historyRowKey(hit.position, targetField);
    if (!indexedKeys.has(key)) return false;
    const loaded = byKey.get(key);
    if (!loaded || loaded.work) return false;
    if (hit.field === 'failure_message' && loaded.role !== 'failure') return false;
    return hasCompleteBody(loaded);
  };

  const bakaMessageMatchesQuery = (text: string, query: string): boolean => {
    if (!text) return false;
    const parts = splitSpecMarkdown(text);
    for (const seg of parts) {
      if (seg.kind !== 'markdown' || !seg.text) continue;
      const plain = TextView.plainText(
        TextView.parse(seg.text, { preserveLineBreaks: true }, markdownExtensions),
      );
      if (findQueryRanges(plain, query, 'literal').length > 0) return true;
    }
    return false;
  };

  const remoteDurableMatches = computed<readonly RemoteFindMatch<DurableFindTarget>[]>(() => {
    const hits = durableSearchHits();
    const bakaHits = durableBakaHits();
    const through = durableSearchThrough();
    const isBakaChat = bakaView() === 'baka';
    if (hits.length === 0 && (!isBakaChat || bakaHits.length === 0)) return [];
    const currentHistory = historyRows();
    const loadedByKey = currentHistory.byKey;
    const loadedRows = currentHistory.ordered;
    const indexedHistoryKeys = locallySearchable().indexedHistoryKeys;
    let firstOrder: HistoryOrder | null = null;
    let firstVisibleAt: number | null = null;
    for (const row of loadedRows) {
      if (!firstOrder && row.order) firstOrder = row.order;
      const ts = rowStartTimestamp(row);
      if (ts !== null && (firstVisibleAt === null || ts < firstVisibleAt)) {
        firstVisibleAt = ts;
      }
      if (firstOrder && firstVisibleAt !== null) break;
    }
    const out: RemoteFindMatch<DurableFindTarget>[] = [];
    if (through > 0) {
      for (const hit of hits) {
        if (hit.field !== 'body' && hit.field !== 'thinking' && hit.field !== 'failure_message') {
          continue;
        }
        if (isBakaChat && hit.field === 'thinking') continue;
        if (isDurableHistoryHitLoaded(hit, loadedByKey, indexedHistoryKeys)) continue;
        const placement: 'before' | 'after' =
          firstOrder && compareHistoryOrder(hit.order, firstOrder) < 0 ? 'before' : 'after';
        out.push({
          key: `${historyRowKey(hit.position)}:${hit.field}`,
          placement,
          target: {
            kind: 'history',
            position: hit.position,
            field: hit.field,
            through,
          },
        });
      }
    }
    if (isBakaChat && bakaHits.length > 0) {
      const loadedBakaTurns = new Set<string>();
      for (const entry of display()) {
        if (entry.kind === 'baka') loadedBakaTurns.add(entry.turnId);
      }
      const seenTurns = new Set<string>();
      for (const hit of bakaHits) {
        if (loadedBakaTurns.has(hit.turnId) || seenTurns.has(hit.turnId)) continue;
        seenTurns.add(hit.turnId);
        const placement: 'before' | 'after' =
          firstVisibleAt !== null && hit.at < firstVisibleAt ? 'before' : 'after';
        out.push({
          key: `baka:${hit.turnId}:${hit.sequence}`,
          placement,
          target: {
            kind: 'baka',
            turnId: hit.turnId,
            sequence: hit.sequence,
            at: hit.at,
          },
        });
      }
    }
    return out;
  });

  // Chat-only reveal used by Cmd+F remote jumps: never steals focus from FindBar,
  // never switches into Trajectory, and never throws unhandled navigation errors.
  const expandTurnForReveal = (rowTurn: string) => {
    if (bakaView() !== 'ordinary') {
      const quiet = display().find(
        (item) => item.kind === 'quietSummary' && item.turnKeys.includes(rowTurn),
      );
      if (quiet) quietGroupState(quiet.key).set(true);
      const quietTurn = display().find(
        (item) => item.kind === 'quietTurn' && item.turnKey === rowTurn,
      );
      if (quiet || quietTurn) {
        turnState(rowTurn).expanded.set(true);
      }
    }
    const turn = projectedTurn(rowTurn);
    if (turn) unfoldTurn(turn);
  };

  const revealHistoryRowInChat = (row: Row): { entryKey: string; rowId: string } | null => {
    const id = stableRowId(row);
    const isBakaChat = bakaView() !== 'ordinary';
    if (isBakaChat && bakaChatHidesRow(row)) return null;
    const rowTurn = historyTurnKey(row);
    if (
      rowTurn !== undefined &&
      row.role !== 'compaction' &&
      chatTurnVisibility(historyRows().byTurn.get(rowTurn) ?? [row]) === 'room' &&
      (!isBakaChat || baka.forTurn(rowTurn).length === 0)
    ) {
      return null;
    }
    if (rowTurn !== undefined) {
      expandTurnForReveal(rowTurn);
    }
    const entry = display().find((item) =>
      item.kind === 'row'
        ? item.rowId === id || item.citationRowIds?.includes(id) === true
        : item.kind === 'sources'
          ? item.citationRowIds?.includes(id) === true
          : item.kind === 'process' &&
            item.group.members.some((member) => member.kind === 'row' && member.rowId === id),
    );
    if (!entry) return null;
    if (row.role === 'user' || row.role === 'thinking' || row.field === 'thinking') {
      rowState(id).expanded.set(true);
    }
    if (entry.kind === 'process') {
      const innerIndex = Math.max(0, entry.group.rowIds.indexOf(id));
      const state = groupState(entry.key);
      state.following.set(false);
      state.opening = undefined;
      state.requestFocus = false;
      if (state.list) {
        state.revealRow = undefined;
        state.list.scrollToIndex({
          index: innerIndex,
          viewPosition: 0.3,
          animated: false,
        });
      } else {
        state.revealRow = entry.group.rowIds[innerIndex];
      }
      state.open.set(true);
    }
    historyFollowPaused.set(true);
    const outerIndex = displayKeys().indexOf(entry.key);
    if (outerIndex >= 0) {
      list?.scrollToIndex({
        index: outerIndex,
        viewPosition: 0.3,
        viewOffset: historyInset(),
        animated: false,
      });
    }
    return { entryKey: entry.key, rowId: id };
  };

  const MAX_LARGE_ROW_HYDRATE_BYTES = 16 * 1024 * 1024;

  const find = createConversationFindController<DurableFindTarget>({
    isAlive: () => alive,
    isSurfaceActive: () => props.visible() && reading() === 'chat',
    collectSegments: (query, mode, terms, plainTextCache) => {
      streamingFindTick();
      rowSegmentCache.prepareQuery(`${mode}\0${query}\0${terms?.join('\x1f') ?? ''}`);
      const now = Date.now();
      const activeKeys = new Set<string>();
      const segments: SearchableSegment[] = [];
      const pushRow = (entryKey: string, row: Row) => {
        const rowId = stableRowId(row);
        const sourceMode = rowStates.get(rowId)?.sourceMode() ?? false;
        const streaming = row.closedAt === null || Boolean(row.preview);
        const cacheKey = `row:${entryKey}:${rowId}`;
        activeKeys.add(cacheKey);
        const signature = `${row.role}\0${row.field ?? ''}\0${sourceMode ? '1' : '0'}\0${row.preview ? '1' : '0'}\0${streaming ? '1' : '0'}`;
        const cached = rowSegmentCache.getOrCompute(
          cacheKey,
          signature,
          {
            text: row.text,
            streaming,
            now,
            throttleMs: STREAM_FIND_THROTTLE_MS,
            onThrottleDeferred: scheduleStreamingFind,
          },
          () => {
            const local: SearchableSegment[] = [];
            collectRowFindSegments(entryKey, row, query, mode, terms, plainTextCache, local);
            return local;
          },
        );
        for (const seg of cached) segments.push(seg);
      };
      for (const item of locallySearchable().items) {
        if (item.kind === 'row') {
          pushRow(item.entryKey, item.row);
        } else {
          for (const msg of baka.forTurn(item.turnId)) {
            const cacheKey = `baka:${item.entryKey}:${msg.sequence}`;
            activeKeys.add(cacheKey);
            const cached = rowSegmentCache.getOrCompute(
              cacheKey,
              'baka',
              { text: msg.text, streaming: false, now, throttleMs: 0 },
              () => {
                const local: SearchableSegment[] = [];
                collectMarkdownSegments(
                  item.entryKey,
                  item.entryKey,
                  undefined,
                  msg.text,
                  false,
                  true,
                  false,
                  query,
                  mode,
                  terms,
                  plainTextCache,
                  local,
                  bakaPartPrefix(msg.sequence),
                );
                return local;
              },
            );
            for (const seg of cached) segments.push(seg);
          }
        }
      }
      rowSegmentCache.prune(activeKeys);
      return segments;
    },
    remoteMatches: remoteDurableMatches,
    remoteSearching: durableSearching,
    remoteHasMore: durableHasMore,
    remoteFailed: durableSearchFailed,
    revealLoaded: (match) => {
      cancelPendingRestore();
      if (navigation() === null) cancelNavigation();
      historyScrollInput = 'idle';
      historyFollowPaused.set(true);
      if (match.rowId) {
        const targetRow = currentRow(match.rowId);
        if (targetRow) {
          const rowTurn = historyTurnKey(targetRow);
          if (rowTurn !== undefined) {
            expandTurnForReveal(rowTurn);
          }
          if (
            targetRow.role === 'user' ||
            targetRow.role === 'thinking' ||
            targetRow.field === 'thinking'
          ) {
            rowState(match.rowId).expanded.set(true);
          }
        }
        const entry = displayEntry(match.entryKey);
        if (entry?.kind === 'process') {
          const state = groupState(entry.key);
          const innerIndex = entry.group.rowIds.indexOf(match.rowId);
          state.following.set(false);
          state.opening = undefined;
          state.requestFocus = false;
          if (innerIndex >= 0) {
            if (state.list) {
              state.revealRow = undefined;
              state.list.scrollToIndex({ index: innerIndex, viewPosition: 0.3, animated: false });
            } else {
              state.revealRow = match.rowId;
            }
          }
          state.open.set(true);
        }
      }
      const outerIndex = displayKeys().indexOf(match.entryKey);
      if (outerIndex >= 0) {
        list?.scrollToIndex({
          index: outerIndex,
          viewPosition: 0.3,
          viewOffset: historyInset(),
          animated: false,
        });
      }
    },
    revealRemote: async (target, _delta, isCurrent) => {
      if (!isCurrent()) return { kind: 'unavailable' };
      if (target.kind === 'baka') {
        try {
          await baka.ensureTurnLoaded(target.turnId, { isActive: isCurrent });
        } catch {
          return { kind: 'unavailable' };
        }
        if (!isCurrent() || baka.forTurn(target.turnId).length === 0) {
          return { kind: 'unavailable' };
        }
        const entryKey = bakaTurnRowKey(target.turnId);
        if (!displayKeys().includes(entryKey)) {
          const navItem = navigationItems().find((item) => item.turnKey === target.turnId);
          if (navItem) {
            const opened = await resetHistory(
              navigationHistoryPosition(navItem),
              latestKnown,
              undefined,
              isCurrent,
              'conversation',
            );
            if (!opened || !isCurrent()) return { kind: 'unavailable' };
          } else {
            const turnFallback = turnFallbackPositions.get(target.turnId);
            if (turnFallback) {
              const opened = await resetHistory(
                { kind: 'row', position: turnFallback.position, field: turnFallback.field },
                turnFallback.through,
                undefined,
                isCurrent,
                'conversation',
              );
              if (!opened || !isCurrent()) return { kind: 'unavailable' };
            } else {
              const walkHistory = async (direction: 'before' | 'after'): Promise<boolean> => {
                while (isCurrent() && !displayKeys().includes(entryKey)) {
                  const cursorBefore = historyWindow()?.[direction] ?? null;
                  if (!cursorBefore) return true;
                  const loaded = direction === 'before' ? await loadOlder() : await loadNewer();
                  if (!loaded || !isCurrent()) return false;
                  const cursorAfter = historyWindow()?.[direction] ?? null;
                  if (cursorAfter === cursorBefore) return false;
                }
                return isCurrent();
              };
              const firstVisibleAt =
                historyRows().ordered.find((r) => typeof r.timestamp === 'number')?.timestamp ??
                null;
              const directions: readonly ('before' | 'after')[] =
                firstVisibleAt !== null && target.at >= firstVisibleAt
                  ? ['after', 'before']
                  : ['before', 'after'];
              for (const direction of directions) {
                if (displayKeys().includes(entryKey)) break;
                const ok = await walkHistory(direction);
                if (!ok) return { kind: 'unavailable' };
              }
            }
          }
        }
        if (!isCurrent()) return { kind: 'unavailable' };
        const outerIndex = displayKeys().indexOf(entryKey);
        if (outerIndex < 0) {
          const win = historyWindow();
          if (win?.before !== null || win?.after !== null) {
            return { kind: 'unavailable' };
          }
          return { kind: 'not_visible' };
        }
        historyFollowPaused.set(true);
        list?.scrollToIndex({
          index: outerIndex,
          viewPosition: 0.3,
          viewOffset: historyInset(),
          animated: false,
        });
        return { kind: 'revealed', entryKey };
      }

      const targetField: 'body' | 'thinking' = target.field === 'thinking' ? 'thinking' : 'body';
      const targetKey = historyRowKey(target.position, targetField);
      let row = historyRows().byKey.get(targetKey);
      if (!row || row.work || !hasCompleteBody(row)) {
        const opened = await resetHistory(
          {
            kind: 'row',
            position: target.position,
            field: targetField,
          },
          target.through,
          undefined,
          isCurrent,
          'conversation',
        );
        if (!opened || !isCurrent()) return { kind: 'unavailable' };
        row = historyRows().byKey.get(targetKey);
      }
      if (isCurrent() && row && !row.work && !hasCompleteBody(row)) {
        const hydrated = await hydrateHistoryRowTail(target.position, targetField, isCurrent);
        if (!hydrated || !isCurrent()) return { kind: 'unavailable' };
        row = historyRows().byKey.get(targetKey);
      }
      if (!isCurrent()) return { kind: 'unavailable' };
      if (!row || row.work) return { kind: 'not_visible' };
      if (!hasCompleteBody(row)) {
        const probe: SearchableSegment[] = [];
        collectRowFindSegments(
          stableRowId(row),
          row,
          find.query(),
          find.mode(),
          find.terms(),
          new BoundedPlainTextCache(8),
          probe,
        );
        if (probe.length === 0) return { kind: 'unavailable' };
        const revealed = revealHistoryRowInChat(row);
        if (!revealed) return { kind: 'not_visible' };
        return { kind: 'revealed', ...revealed, partial: true };
      }
      const revealed = revealHistoryRowInChat(row);
      if (!revealed) return { kind: 'not_visible' };
      return { kind: 'revealed', ...revealed };
    },
    loadMoreRemote: async () => {
      const through = durableSearchThrough();
      if (!alive || !durableSearchQuery || durableSearching()) {
        return false;
      }
      const hasMoreHistory = through > 0 && durableNextAfter !== null && !durableHistoryDone;
      const hasMoreBaka = bakaView() === 'baka' && durableBakaNextBefore !== null;
      if (!hasMoreHistory && !hasMoreBaka) return false;
      return fetchDurablePages(
        durableSearchSeq,
        durableSearchQuery,
        through,
        DURABLE_FIND_MAX_PAGES,
      );
    },
    onClose: (restoreFocus) => {
      durableSearchSeq += 1;
      durableSearchKey = null;
      durableSearchQuery = null;
      durableNextAfter = null;
      durableBakaNextBefore = null;
      durableBakaInitialized = false;
      durableHistoryDone = false;
      if (durableSearchTimer !== undefined) {
        clearTimeout(durableSearchTimer);
        durableSearchTimer = undefined;
      }
      if (streamingFindTimer !== undefined) {
        clearTimeout(streamingFindTimer);
        streamingFindTimer = undefined;
      }
      rowSegmentCache.clear();
      batch(() => {
        durableSearchHits.set([]);
        durableBakaHits.set([]);
        durableSearchThrough.set(0);
        durableSearching.set(false);
        durableHasMore.set(false);
        durableSearchFailed.set(false);
      });
      if (restoreFocus && alive && focused()) props.focusComposer();
    },
  });

  effect(() => {
    findIndexGate.set(find.active() && find.query().trim().length > 0);
  });

  // Run full-session durable search via AgentHistorySearch (and bakaOutbox for Baka SendUser
  // replies) so matches in unloaded history pages are discovered without leaving Cmd+F.
  const DURABLE_FIND_DEBOUNCE_MS = 140;
  const DURABLE_FIND_MAX_PAGES = 6;
  const ORDINARY_FIND_FIELDS: readonly ('body' | 'thinking' | 'failure_message')[] = [
    'body',
    'thinking',
    'failure_message',
  ];
  const BAKA_FIND_FIELDS: readonly ('body' | 'failure_message')[] = ['body', 'failure_message'];
  const BAKA_OUTBOX_FIND_LIMIT = 50;

  const fetchDurablePages = async (
    seq: number,
    query: string,
    through: number,
    maxPages: number,
  ): Promise<boolean> => {
    const isBakaChat = bakaView() === 'baka';
    const collected = [...durableSearchHits()];
    const collectedBakaByTurn = new Map<string, DurableBakaHit>();
    for (const hit of durableBakaHits()) collectedBakaByTurn.set(hit.turnId, hit);
    let after = durableNextAfter;
    let historyDone = durableHistoryDone || through <= 0;
    let bakaBefore = durableBakaNextBefore;
    let bakaInitialized = durableBakaInitialized;
    let addedDisplayable = false;
    batch(() => {
      durableSearching.set(true);
      durableSearchFailed.set(false);
    });
    try {
      const loadedBakaTurns = new Set<string>();
      if (isBakaChat) {
        for (const entry of display()) {
          if (entry.kind === 'baka') loadedBakaTurns.add(entry.turnId);
        }
      }
      for (let pageIndex = 0; pageIndex < maxPages; pageIndex += 1) {
        if (!alive || seq !== durableSearchSeq) return false;
        let didWork = false;
        if (!historyDone) {
          didWork = true;
          const page: AgentHistorySearchPage = await host.query('agent', 'search', {
            sessionId,
            through,
            after,
            query,
            caseSensitive: false,
            wholeWord: false,
            includeInternal: !isBakaChat,
            fields: isBakaChat ? [...BAKA_FIND_FIELDS] : [...ORDINARY_FIND_FIELDS],
            chatMode: isBakaChat ? 'baka' : 'ordinary',
          });
          if (!alive || seq !== durableSearchSeq) return false;
          const loadedByKey = historyRows().byKey;
          const indexedKeys = locallySearchable().indexedHistoryKeys;
          for (const hit of page.matches) {
            collected.push(hit);
            if (!addedDisplayable && !isDurableHistoryHitLoaded(hit, loadedByKey, indexedKeys)) {
              addedDisplayable = true;
            }
          }
          after = page.nextAfter;
          if (after === null) historyDone = true;
        }
        if (isBakaChat && (!bakaInitialized || bakaBefore !== null)) {
          didWork = true;
          const outboxPage = await host.query('agent', 'bakaOutbox', {
            sessionId,
            limit: BAKA_OUTBOX_FIND_LIMIT,
            ...(bakaInitialized && bakaBefore !== null ? { before: bakaBefore } : { tail: true }),
          });
          if (!alive || seq !== durableSearchSeq) return false;
          bakaInitialized = true;
          if (outboxPage.isBaka) {
            for (const msg of outboxPage.messages) {
              const turnId = msg.turnId?.trim();
              if (!turnId || collectedBakaByTurn.has(turnId)) continue;
              if (bakaMessageMatchesQuery(msg.text, query)) {
                collectedBakaByTurn.set(turnId, {
                  turnId,
                  sequence: msg.sequence,
                  at: msg.at,
                });
                if (!loadedBakaTurns.has(turnId)) addedDisplayable = true;
              }
            }
            const nextBefore = outboxPage.nextBefore ?? null;
            bakaBefore =
              nextBefore !== null && (bakaBefore === null || nextBefore < bakaBefore)
                ? nextBefore
                : null;
          } else {
            bakaBefore = null;
          }
        }
        const hasMoreAfterPass = !historyDone || (isBakaChat && bakaBefore !== null);
        if (!didWork || !hasMoreAfterPass || addedDisplayable) break;
      }
      if (!alive || seq !== durableSearchSeq) return false;
      durableNextAfter = after;
      durableHistoryDone = historyDone;
      durableBakaNextBefore = bakaBefore;
      durableBakaInitialized = bakaInitialized;
      const mergedBaka = Array.from(collectedBakaByTurn.values()).sort(
        (a, b) => a.sequence - b.sequence,
      );
      batch(() => {
        durableSearchHits.set(collected);
        durableBakaHits.set(mergedBaka);
        durableSearchThrough.set(through);
        durableHasMore.set(!historyDone || (isBakaChat && bakaBefore !== null));
        durableSearching.set(false);
        durableSearchFailed.set(false);
      });
      return addedDisplayable;
    } catch {
      if (!alive || seq !== durableSearchSeq) return false;
      batch(() => {
        durableSearching.set(false);
        durableSearchFailed.set(true);
      });
      return false;
    }
  };
  effect(() => {
    const isActive = find.active();
    const rawQuery = find.query();
    const trimmed = rawQuery.trim();
    const mode = find.mode();
    const terms = find.terms();
    const isBakaChat = bakaView() === 'baka';
    const singleTermQuery =
      mode === 'literal' || ((terms === undefined || terms.length <= 1) && !/\s/.test(trimmed));
    if (!isActive || !trimmed || !singleTermQuery) {
      if (durableSearchTimer !== undefined) {
        clearTimeout(durableSearchTimer);
        durableSearchTimer = undefined;
      }
      durableSearchSeq += 1;
      durableSearchKey = null;
      durableSearchQuery = null;
      durableNextAfter = null;
      durableBakaNextBefore = null;
      durableBakaInitialized = false;
      durableHistoryDone = false;
      untracked(() => {
        durableSearchHits.set([]);
        durableBakaHits.set([]);
        durableSearchThrough.set(0);
        durableSearching.set(false);
        durableHasMore.set(false);
        durableSearchFailed.set(false);
      });
      return;
    }
    const query = mode === 'literal' ? rawQuery : trimmed;
    const queryKey = `${isBakaChat ? 'baka' : 'ordinary'}\0${query}`;
    // Pin the historical search fence for the lifetime of an active query so new
    // live messages advancing historyWindow.through never restart the full scan.
    if (durableSearchKey === queryKey) return;
    const win = historyWindow();
    const loadedRows = rows();
    const hasIncompleteOrFoldedRow = loadedRows.some(
      (row) => Boolean(row.work) || !hasCompleteBody(row),
    );
    const hasUnloadedHistory = Boolean(
      win?.before != null || win?.after != null || hasIncompleteOrFoldedRow,
    );
    const hasUnloadedBaka = isBakaChat && (baka.hasMoreBefore() || hasUnloadedHistory);
    const through = win?.through ?? latestKnown;
    if ((through <= 0 || !hasUnloadedHistory) && !hasUnloadedBaka) {
      if (durableSearchTimer !== undefined) {
        clearTimeout(durableSearchTimer);
        durableSearchTimer = undefined;
      }
      durableSearchSeq += 1;
      durableSearchKey = null;
      durableSearchQuery = null;
      durableNextAfter = null;
      durableBakaNextBefore = null;
      durableBakaInitialized = false;
      durableHistoryDone = false;
      untracked(() => {
        durableSearchHits.set([]);
        durableBakaHits.set([]);
        durableSearchThrough.set(0);
        durableSearching.set(false);
        durableHasMore.set(false);
        durableSearchFailed.set(false);
      });
      return;
    }
    if (durableSearchTimer !== undefined) {
      clearTimeout(durableSearchTimer);
      durableSearchTimer = undefined;
    }
    const seq = ++durableSearchSeq;
    durableSearchKey = queryKey;
    durableSearchQuery = query;
    durableNextAfter = null;
    durableBakaNextBefore = null;
    durableBakaInitialized = false;
    durableHistoryDone = !hasUnloadedHistory || through <= 0;
    untracked(() => {
      durableSearchHits.set([]);
      durableBakaHits.set([]);
      durableSearchThrough.set(through);
      durableSearching.set(true);
      durableHasMore.set(false);
      durableSearchFailed.set(false);
    });
    durableSearchTimer = setTimeout(() => {
      durableSearchTimer = undefined;
      void fetchDurablePages(seq, query, through, DURABLE_FIND_MAX_PAGES);
    }, DURABLE_FIND_DEBOUNCE_MS);
  });

  // Close chat find cleanly when switching into trajectory view, and suspend pending
  // find work and caches while this session is hidden in the hot pool.
  effect(() => {
    if (reading() !== 'chat' && find.open()) {
      untracked(() => find.close(false));
    }
  });
  effect(() => {
    if (!props.visible()) {
      durableSearchSeq += 1;
      if (durableSearchTimer !== undefined) {
        clearTimeout(durableSearchTimer);
        durableSearchTimer = undefined;
      }
      if (streamingFindTimer !== undefined) {
        clearTimeout(streamingFindTimer);
        streamingFindTimer = undefined;
      }
      untracked(() => {
        durableSearching.set(false);
        find.cancelPending();
        find.clearCache();
      });
    }
  });

  const openFind = (initialQuery?: string) => {
    if (!alive) return;
    if (reading() === 'trajectory' && initialQuery === undefined) {
      props.openRecall?.();
      return;
    }
    if (reading() !== 'chat') reading.set('chat');
    find.openFind({ initialQuery, focusInput: true });
  };

  const exportSelectionActive = () => isMessageExportSupported() && batchExport.active();
  const supportsForwarding = () =>
    platform.desktop && !props.compact && stableBakaView() === 'ordinary';
  const canReceiveForward = () =>
    alive &&
    supportsForwarding() &&
    !batchExport.active() &&
    !recovering() &&
    autoSend() === null &&
    sendBlock() === null &&
    !holding;
  const reloadForwardDraft = async () => {
    const stored = await loadDraft(client);
    draftWriteQueue.clear(host, sessionId);
    if (!alive) return;
    draftRevision = stored.revision;
    persistedDraftText = stored.text;
    const restored = pendingDraft
      ? mergeRestoredIntoHeldDraft({ ...pendingDraft, quotes: [] }, stored)
      : stored;
    draft.set(restored.text);
    quotes.set(stored.quotes ?? []);
    focusedQuote.set(null);
    attachments.restore(restored.attachments);
    if (pendingDraft) changeDraft(restored.text);
  };
  const forwardDraftQuotes: ForwardTarget['forwardDraftQuotes'] = async (incoming) => {
    if (!(await flushDraft())) throw new UiError('Could not save the draft.');
    if (!canReceiveForward() || hasQueuedDraftWrite() || pendingDraft)
      throw new UiError('This conversation action is no longer current.');
    const next = restoredDraftQuotes(quotes(), [incoming]);
    const limit = draftQuoteLimit(restoredDraftQuotes(next, restoringQuotes));
    if (limit) return limit;
    savingForward.set(true);
    try {
      saveTask = persistDraft({ text: draft(), quotes: next, ...attachments.snapshot() }).catch(
        async (reason) => {
          if (alive && errorMessage(reason) === 'draft revision conflicts with a newer saved value')
            await reloadForwardDraft();
          throw reason;
        },
      );
      await saveTask;
      if (alive) {
        quotes.set(next);
        if (pendingDraft) changeDraft(draft());
      }
      return 'saved';
    } finally {
      saveTask = null;
      savingForward.set(false);
      if (alive) startSave();
      else if (pendingDraft !== null && !savingFailed()) enqueuePendingDraft(true);
    }
  };
  // Keep SessionInspector mutually exclusive with the trajectory detail inspector.
  effect(() => {
    if (inspectorOpen() && untracked(selectedTrajectory) !== null) {
      closeTrajectoryInspector();
    }
  });

  const trajectoryExpandedEscape = () =>
    reading() === 'trajectory' &&
    selectedTrajectory() !== null &&
    trajectorySurfaceMode() === 'expanded';
  const findEscape = () => find.active();
  const trajectoryRangeEscape = () =>
    reading() === 'trajectory' && trajectoryResolvedRange() !== null;
  effect(() => {
    if (focused() && props.visible() && !hasOpenModalSurface() && floatingInspector()) {
      return keymap.bind('escape', () => setInspectorOpen(false), { when: 'always' });
    }
  });
  effect(() => {
    if (
      focused() &&
      props.visible() &&
      !hasOpenModalSurface() &&
      !floatingInspector() &&
      trajectoryExpandedEscape()
    ) {
      return keymap.bind('escape', () => trajectorySurfaceMode.set('docked'), { when: 'always' });
    }
  });
  effect(() => {
    if (
      focused() &&
      props.visible() &&
      !hasOpenModalSurface() &&
      !floatingInspector() &&
      !exportSelectionActive() &&
      reading() === 'trajectory' &&
      selectedTrajectory()?.kind === 'trajectory-request'
    ) {
      return keymap.bind('e', toggleTrajectorySurfaceMode, { when: 'notEditing' });
    }
  });
  effect(() => {
    if (
      focused() &&
      props.visible() &&
      !hasOpenModalSurface() &&
      !floatingInspector() &&
      !trajectoryExpandedEscape() &&
      !exportSelectionActive() &&
      findEscape()
    ) {
      return keymap.bind('escape', () => find.close(true), { when: 'always' });
    }
  });
  effect(() => {
    if (
      focused() &&
      props.visible() &&
      !hasOpenModalSurface() &&
      !floatingInspector() &&
      !exportSelectionActive() &&
      !findEscape() &&
      trajectoryRangeEscape()
    ) {
      return keymap.bind('escape', () => selectTrajectoryRange(null), { when: 'always' });
    }
  });
  effect(() => {
    const stop = props.stopAction();
    if (
      focused() &&
      props.visible() &&
      !hasOpenModalSurface() &&
      !floatingInspector() &&
      !trajectoryExpandedEscape() &&
      !exportSelectionActive() &&
      !findEscape() &&
      !trajectoryRangeEscape() &&
      runId() !== null
    ) {
      return keymap.bind('escape', stop, { when: 'always' });
    }
  });
  const promptHistory = computed(() => {
    const merged: { id: string; text: string }[] = [];
    for (const row of [...rows(), ...live()]) {
      if (
        row.role === 'user' &&
        row.field === 'body' &&
        !row.origin &&
        hasCompleteBody(row) &&
        row.text.trim().length > 0
      ) {
        const prev = merged.at(-1);
        const id = stableRowId(row);
        if (prev && prev.id === id) prev.text = row.text;
        else merged.push({ id, text: row.text });
      }
    }
    const texts = merged.map((entry) => entry.text);
    for (const status of sendStatuses()) {
      if (status.state !== 'failed' && status.text.trim().length > 0) texts.push(status.text);
    }
    return dedupePromptHistory(texts);
  });
  const replyPageLimit = 24;
  const bakaReplyText = async (ordinal: number, current: () => boolean) => {
    const find = recentBakaReply(ordinal);
    let before: number | undefined;
    for (let i = 0; i < replyPageLimit; i++) {
      const page = await host.query('agent', 'bakaOutbox', {
        sessionId,
        ...(before === undefined ? { tail: true } : { before }),
      });
      if (!current() || !page.isBaka) return null;
      const message = find(page.messages);
      if (message) return formatBakaMessagePlainText(message);
      if (page.nextBefore == null || (before !== undefined && page.nextBefore >= before)) break;
      before = page.nextBefore;
    }
    return null;
  };
  const assistantReplyText = async (ordinal: number, current: () => boolean) => {
    const find = recentReplyTarget(ordinal);
    let position: HistoryPosition = { kind: 'tail' };
    let fence: number | null = null;
    for (let i = 0; i < replyPageLimit; i++) {
      const page = await history(fence, position, 'chat');
      if (!current()) return null;
      fence = page.through;
      const target = find(page.chunks);
      if (target)
        return readOriginal(
          host,
          {
            sessionId,
            through: fence,
            role: 'assistant',
            position: target,
            key: historyRowKey(target),
          },
          current,
        );
      if (!page.before) break;
      position = { kind: 'before', cursor: page.before };
    }
    return null;
  };
  let copyRequest = 0;
  effect(() => {
    if (!props.visible()) copyRequest++;
  });
  const appliedRole = () => {
    const snapshot = permissions.snapshot();
    const role = snapshot?.appliedRole;
    return role && props.openRole
      ? { name: role.name, open: () => props.openRole!(role, snapshot.backend) }
      : undefined;
  };
  const toggleInspector = () => {
    selectedSourceKey.set(null);
    setInspectorOpen(!inspectorOpen());
  };
  const backToChat = () => chooseReading({ owner: sessionId, mode: 'chat' });
  const capsuleActions: BakaChatActions = {
    empty: isSessionEmpty,
    reading,
    trajectory: () => chooseReading({ owner: sessionId, mode: 'trajectory' }),
    backToChat,
  };
  const renderInspector = (embedded: boolean) => (
    <SessionInspector
      embedded={embedded}
      sessionId={sessionId}
      workspacePath={isBakaHeader() ? undefined : workspace() || undefined}
      visible={inspectorVisible}
      floating={!inspectorSideBySide()}
      assetsFocusTick={assetsFocusTick}
      activeWorktree={isBakaHeader() ? undefined : props.activeWorktree}
      selectWorktree={isBakaHeader() ? undefined : props.selectWorktree}
      sources={isBakaHeader() ? undefined : props.sources}
      answerSources={inspectorSources}
      links={inspectorLinks}
      scanError={assetsScanError}
      openSessionLink={props.openLink}
      openHistoryAttachment={openHistoryAttachment}
      jumpToAsset={jumpToAsset}
      openLink={openLink}
      openChanges={
        isBakaHeader()
          ? undefined
          : (props.openChangesWithWorktree ?? (props.changes ? () => props.changes!() : undefined))
      }
      openFiles={isBakaHeader() ? undefined : props.files}
      openLaunchpad={isBakaHeader() ? undefined : props.openLaunchpad}
      openPullRequest={isBakaHeader() ? undefined : props.openPullRequest}
      onTabChange={(tab) => inspectorTab.set(tab)}
    />
  );
  const ownHandle: ConversationHandle = {
    details: () => renderInspector(true),
    bakaCapsule: () => (floatingBaka() && !floatingInspector() ? capsuleActions : null),
    openFind,
    navigateAdjacentTurn,
    newDiscovery: () => {
      const latest = baka.latest();
      return Boolean(latest?.discovery && latest.sequence > bakaReadThrough());
    },
    bakaChoiceVisibility,
    lastFocusedBakaChoiceKey: lastFocusedChoiceKey,
    jumpToBakaChoice,
    dismissAllBakaChoices,
    inspectorInset: () => {
      if (ownHandle.empty()) return 0;
      if (reading() === 'trajectory' && selectedTrajectory() !== null) {
        const layout = trajectoryContainerLayout();
        if (layout.kind === 'docked') return layout.width;
      }
      return !panel() && inspectorOpen() && inspectorSideBySide() ? inspectorWidth : 0;
    },
    inspectorSideBySide: () =>
      (reading() === 'trajectory' &&
        selectedTrajectory() !== null &&
        trajectoryContainerLayout().kind === 'docked') ||
      inspectorSideBySide(),
    trajectoryWideDrawerOpen: () =>
      reading() === 'trajectory' &&
      selectedTrajectory() !== null &&
      trajectoryContainerLayout().kind === 'expanded',
    sessionId,
    prediction,
    title: () => (title() === null ? null : title() || tr('Untitled conversation')),
    recentMessages() {
      const merged: { id: string; role: 'user' | 'assistant'; text: string }[] = [];
      for (const row of [...rows(), ...live()]) {
        if (
          (row.role === 'user' || row.role === 'assistant') &&
          row.field === 'body' &&
          !row.origin &&
          row.text.trim().length > 0
        ) {
          const prev = merged.at(-1);
          const id = stableRowId(row);
          if (prev && prev.id === id) prev.text = row.text;
          else merged.push({ id, role: row.role, text: row.text });
        }
      }
      return merged.slice(-6);
    },
    queue: queueSession,
    interactions,
    executionWaitMessage,
    transcriptError,
    reconnect: () => retryTranscript(sessionId),
    attachmentMetadataFailed,
    retryAttachmentMetadata: () => retryAttachmentMetadata(sessionId),
    draft,
    quotes,
    removeQuote(index) {
      if (!canEditDraft()) return;
      quotes.set(quotes().filter((_, i) => i !== index));
      const focused = focusedQuote();
      if (focused === index) focusedQuote.set(null);
      else if (focused !== null && focused > index) focusedQuote.set(focused - 1);
      changeDraft(draft());
    },
    setQuoteNote,
    focusedQuote,
    focusQuote: (index) => focusedQuote.set(index),
    jumpToQuote: (quote) => void jumpToQuoteTarget(quote),
    selectionAskMode,
    selectingMessages: exportSelectionActive,
    canReceiveForward,
    forwardDraftQuotes,
    addDraftQuotes,
    attachments,
    previewImage: props.previewImage,
    openAttachment: props.openAttachment,
    editable: canEditDraft,
    loading: () => !ready() || !draftReady(),
    sendBlock,
    backend,
    modelDetails,
    refreshModel,
    permissions,
    goal,
    projectMcp,
    workspace,
    sessionRevision,
    workspaceUnavailable,
    refreshWorkspace,
    empty: isSessionEmpty,
    connected,
    error: () => (connected() ? error() : ''),
    dismissError: () => {
      if (alive) error.set('');
    },
    notice: () => (connected() ? notice() : ''),
    sends: sendStatuses,
    retrySend: retryOriginal,
    editSend: editOriginal,
    checkSend,
    dismissSend: dismissOriginal,
    recovering: () => !receiptsKnown() || sending() || autoSending(),
    sideSettled: () =>
      ready() &&
      draftReady() &&
      !draftReloading() &&
      receiptsKnown() &&
      runId() === null &&
      !confirmingContinuation() &&
      !sending() &&
      opening() === null &&
      autoSend() === null &&
      activeSends().size === 0 &&
      pendingMessages().length === 0 &&
      unresolved().length === 0 &&
      !runnableQueued() &&
      freezeState().kind === 'idle' &&
      live().length === 0 &&
      toolActivity().length === 0 &&
      draft().trim() === '' &&
      attachments.files().length === 0 &&
      quotes().length === 0 &&
      hasSettledSideAnswer(rows()),
    stopping,
    execution,
    continuation,
    continuing: confirmingContinuation,
    continueRun,
    metrics: () => metricText(metrics()),
    contextUsage: () => {
      const value = metrics();
      if (value?.contextTokens == null || !value.contextWindow) return null;
      return {
        tokens: value.contextTokens,
        outputTokensPerSecond: value.outputTokensPerSecond ?? null,
        window: value.contextWindow,
        approximate: value.approximate || value.contextLastKnown,
      };
    },
    promptHistory,
    changeDraft,
    submit(event) {
      if (props.compact) resumeHistoryFollowing();
      void send(event.text);
    },
    submitFollowUp(text) {
      if (props.compact) list?.scrollToEnd({ animated: false });
      return send(text);
    },
    sendRendered,
    sendExternalPrompt,
    run: runId,
    activeTurn: runTurn,
    activityTurn: () => {
      const group = projection().entries.findLast((entry) => entry.kind === 'process');
      return group?.kind === 'process' ? group.turnKey : null;
    },
    hasUnsavedDraft: () =>
      saveTask !== null ||
      pendingDraft !== null ||
      heldDraft !== null ||
      savingFailed() ||
      draftWriteQueue.hasFailed(host, sessionId),
    needsLeaveFlush: () =>
      needsConversationLeaveFlush({
        hasHeldDraft: heldDraft !== null,
        hasDirectSaveTask: saveTask !== null,
        hasPendingDraft: pendingDraft !== null,
        draftReloading: draftReloading(),
      }),
    flushDraftBackground,
    async flushDraft() {
      if (!draftReady()) return true;
      const flushed = await flushDraft();
      if (!flushed) return false;
      // Edits can arrive while the saved draft is being flushed. Held edits
      // must survive until the send reserves them, before this view is disposed.
      if (heldDraft !== null) {
        notice.set(uiMessage('Wait for the message to send before switching.'));
        return false;
      }
      return !savingFailed();
    },
    captureScrollPosition,
    focus() {
      cancelNavigation();
      props.focusComposer();
    },
    reveal,
    focusHistory() {
      cancelNavigation();
      list?.focus();
    },
    stepSibling,
    focusActivity(turnId) {
      cancelNavigation();
      cancelPlacing();
      if (reading() === 'trajectory') {
        const target = turnId ?? runTurn();
        if (target !== null) jumpTrajectoryTurn(target);
        return;
      }
      const group = projection().entries.findLast(
        (entry) => entry.kind === 'process' && entry.turnKey === turnId,
      );
      if (group?.kind !== 'process') {
        const index = display().findLastIndex(
          (entry) => entry.kind === 'row' && historyTurnKey(currentRow(entry.rowId)) === turnId,
        );
        if (index >= 0) {
          list?.scrollToIndex({ index, viewPosition: 0, viewOffset: historyInset() });
          list?.focus();
        }
        return;
      }
      const turn = projectedTurn(group.turnKey);
      if (!turn) return;
      unfoldTurn(turn);
      const state = groupState(group.key);
      const opening = !state.open();
      if (opening) {
        innerReader.set(group.closed ? group.key : null);
        state.opening = group.closed ? 'top' : 'bottom';
        state.following.set(!group.closed);
      }
      state.open.set(true);
      if (opening) loadGroupSteps(group.key, group.closed ? 'start' : 'end');
      const index = displayKeys().indexOf(group.key);
      if (index >= 0) list?.scrollToIndex({ index, viewPosition: 0, viewOffset: historyInset() });
      state.requestFocus = true;
      if (state.list) {
        state.requestFocus = false;
        state.list.focus();
      } else list?.focus();
    },
    async copyReply(argument) {
      const request = ++copyRequest;
      let view: ReturnType<typeof bakaView> | undefined;
      const current = () =>
        alive &&
        props.visible() &&
        request === copyRequest &&
        (view === undefined || view === bakaView());
      try {
        const ordinal = argument ? Number(argument) : 1;
        if (argument && (!/^[1-9]\d*$/.test(argument) || !Number.isSafeInteger(ordinal)))
          throw new UiError('Use /copy or /copy followed by a positive integer.');
        await baka.whenIdentified;
        if (!current()) return false;
        view = bakaView();
        if (view === 'unknown') throw new UiError('Conversation history is unavailable');
        const text =
          view === 'baka'
            ? await bakaReplyText(ordinal, current)
            : await assistantReplyText(ordinal, current);
        if (!current()) return false;
        if (text === null) throw new UiError('No matching reply found in recent messages.');
        await writeClipboardText(text);
        if (current()) toast.show({ id: 'message.copy', tone: 'info', message: tr('Copied') });
        return true;
      } catch (reason) {
        if (current()) reportClipboardError(reason);
        return false;
      }
    },
    jumpLatest(turnId, reload = false) {
      if (!alive) return;
      cancelNavigation();
      returnJumpTarget.set(null);
      cancelPendingRestore();
      cancelScrollSave();
      cancelPlacing();
      if (!props.compact) clearSessionReadingPosition(sessionId);
      const showLatest = (animated = false) => {
        if (reading() === 'trajectory' && trajectoryRange() !== null) selectTrajectoryRange(null);
        followLatestActivity(turnId ?? runTurn());
        resumeHistoryFollowing(animated);
      };
      // The loaded window already reaches the latest row and follows new ones:
      // scroll it in place, keeping the rows above, without waiting on the Host.
      if (
        !reload &&
        atHistoryTail() &&
        navigation() === null &&
        historyWindow()?.view === chatHistoryView()
      ) {
        props.focusComposer();
        showLatest(true);
        return;
      }
      const target: HistoryNavigation = { kind: 'tail' };
      historyDestination = {
        position: { kind: 'tail' },
        explicit: true,
        failed: false,
      };
      navigation.set(target);
      props.focusComposer();
      void (async () => {
        try {
          if (
            !(await resetHistory(
              { kind: 'tail' },
              null,
              undefined,
              () => navigation() === target,
            )) ||
            !alive ||
            navigation() !== target
          )
            return;
          showLatest();
        } finally {
          if (navigation() === target) navigation.set(null);
        }
      })().catch(report);
    },
    stop,
    async compact(prompt) {
      if (!alive) return;
      if (runId() !== null) throw new UiError('Wait for the current run before compacting.');
      const expectedBackend = backend();
      if (expectedBackend === null) throw new UiError('Choose a model before compacting.');
      const model = await selection(expectedBackend);
      if (!alive || model === null) return;
      if (!sameBackend(backend(), expectedBackend))
        throw new UiError('The model changed before confirmation. Send again to confirm it.');
      const result = await props.control('compact', {
        sessionId,
        model: model.model,
        thinkingLevel: model.thinkingLevel,
        prompt: prompt?.trim() || null,
      });
      if (!alive) return;
      if (result.kind !== 'started')
        throw new UiError('Context compaction rejected: {reason}', {
          reason: result.reason,
        });
      await observe();
      ownHandle.jumpLatest(null, true);
    },
    refresh() {
      executionRevision.set(executionRevision() + 1);
      return observe();
    },
  };
  const readTarget = () => {
    const observed = readState();
    const exposure = readExposure();
    if (
      !alive ||
      !props.visible() ||
      !props.foreground() ||
      !observed.hasUnread ||
      !ready() ||
      !atHistoryTail() ||
      historyFollowPaused() ||
      navigation() !== null ||
      runId() !== null ||
      observed.through < runThrough ||
      (historyWindow()?.through ?? -1) < observed.through ||
      observed.tailMessageId === null
    )
      return null;
    const tail = rows().findLast((row) => row.messageId === observed.tailMessageId);
    const tailTurn = historyTurnKey(tail);
    if (
      !tail?.position ||
      (reading() === 'chat' &&
        tailTurn !== undefined &&
        chatTurnVisibility(historyRows().byTurn.get(tailTurn)) === 'room' &&
        (bakaView() === 'ordinary' || baka.forTurn(tailTurn).length === 0))
    ) {
      if (
        reading() !== 'chat' ||
        innerReader() !== null ||
        historyBelow() ||
        (bakaView() !== 'ordinary' && baka.outboxStatus() !== 'ready')
      )
        return null;
      const entries = display();
      if (entries.length > 0 && !visibleRows().has(entries.at(-1)!.key)) return null;
      return {
        kind: 'row' as const,
        observed,
        exposure,
        messageId: observed.tailMessageId,
        identity: historyIdentity,
      };
    }
    const id = stableRowId(tail);
    const entries = display();
    const entry = entries.find((item) =>
      item.kind === 'row'
        ? item.rowId === id
        : item.kind === 'process' && item.group.rowIds.includes(id),
    );
    if (!entry) {
      if (
        bakaView() !== 'baka' ||
        reading() !== 'chat' ||
        !bakaChatHidesRow(tail) ||
        innerReader() !== null ||
        historyBelow() ||
        baka.outboxStatus() !== 'ready'
      )
        return null;
      const anchorKey = resolveBakaHiddenTailAnchorKey(tail, entries);
      if (anchorKey !== null && !visibleRows().has(anchorKey)) return null;
      return {
        kind: 'row' as const,
        observed,
        exposure,
        messageId: observed.tailMessageId,
        identity: historyIdentity,
      };
    }
    if (!visibleRows().has(entry.key)) return null;
    if (entry.kind === 'process') {
      const state = groupState(entry.key);
      if (!state.open()) {
        if (innerReader() !== null) return null;
        return {
          kind: 'row' as const,
          observed,
          exposure,
          messageId: observed.tailMessageId,
          identity: historyIdentity,
        };
      }
      if (
        !state.visibleRows().has(id) ||
        (innerReader() !== null && innerReader() !== entry.key) ||
        !state.list ||
        !state.rowNodes.get(id) ||
        !list
      )
        return null;
      return {
        kind: 'process' as const,
        observed,
        exposure,
        messageId: observed.tailMessageId,
        state,
        row: state.rowNodes.get(id)!,
        reader: state.list,
        viewport: list,
        lease: state.lease,
        identity: historyIdentity,
      };
    }
    if (innerReader() !== null) return null;
    return {
      kind: 'row' as const,
      observed,
      exposure,
      messageId: observed.tailMessageId,
      identity: historyIdentity,
    };
  };
  let wasViewing = false;
  effect(() => {
    const viewing = props.visible() && props.foreground();
    if (viewing !== wasViewing) {
      wasViewing = viewing;
      untracked(() => (viewing ? void beginReadVisit() : endReadVisit()));
    }
    if (!viewing) {
      attemptedRead = null;
      return;
    }
    if (sessionReadHeld()) return;
    if (acknowledging()) return;
    const target = readTarget();
    if (!target) return;
    if (
      attemptedRead?.revision === target.observed.revision &&
      attemptedRead.messageId === target.messageId &&
      attemptedRead.exposure === target.exposure
    )
      return;
    attemptedRead = {
      revision: target.observed.revision,
      messageId: target.messageId,
      exposure: target.exposure,
    };
    acknowledging.set(true);
    void (async () => {
      if (target.kind === 'process') {
        // Nested List viewability is local. Intersect the real row with both
        // scroll viewports so a group header alone cannot acknowledge its tail.
        const measured = await Promise.all([
          target.row.measure(),
          target.reader.measure(),
          target.viewport.measure(),
        ]);
        if (measured.some((bounds) => bounds === null)) return;
        const left = Math.max(...measured.map((bounds) => bounds!.pagePosition.x));
        const top = Math.max(...measured.map((bounds) => bounds!.pagePosition.y));
        const right = Math.min(
          ...measured.map((bounds) => bounds!.pagePosition.x + bounds!.bounds.size.width),
        );
        const bottom = Math.min(
          ...measured.map((bounds) => bounds!.pagePosition.y + bounds!.bounds.size.height),
        );
        if (left >= right || top >= bottom) return;
      }
      const current = readTarget();
      if (
        !current ||
        current.identity !== target.identity ||
        current.exposure !== target.exposure ||
        current.observed.revision !== target.observed.revision ||
        current.messageId !== target.messageId ||
        (target.kind === 'process' &&
          (current.kind !== 'process' ||
            current.state !== target.state ||
            current.lease !== target.lease))
      )
        return;
      const rollbackOptimisticRead = props.onMarkReadStart?.(sessionId, {
        revision: target.observed.revision,
        tailMessageId: target.messageId,
      });
      let committed = false;
      try {
        const attempt = await host.control('markRead', {
          sessionId,
          messageId: target.messageId,
        });
        const reply = attempt.reply as OperationReply;
        if (reply.receipt.kind !== 'recorded' || reply.receipt.outcome.kind !== 'returned')
          throw new UiError('The read confirmation is still unknown.');
        if (reply.receipt.outcome.result.kind === 'failure')
          throw new Error(reply.receipt.outcome.result.diagnostic);
        const result = reply.receipt.outcome.result.value as AgentMarkReadResult;
        if (result.kind === 'rejected')
          throw new UiError('Read confirmation rejected: {reason}', {
            reason: result.reason,
          });
        committed = true;
        batch(() => {
          rollbackOptimisticRead?.();
          props.onSessionRead?.(result.session);
          if (alive) acceptReadState(result.session);
        });
      } finally {
        if (!committed) rollbackOptimisticRead?.();
      }
    })()
      .catch((reason) => report(reason, 'Could not mark conversations as read.'))
      .finally(() => {
        if (alive) acknowledging.set(false);
      });
  });
  props.attach(ownHandle);

  // A fork made to regenerate a reply sends its prefilled text once sending is possible,
  // unless the draft was changed first.
  effect(() => {
    if (opening() === null) return;
    const attachmentFailed =
      attachments.error() !== '' ||
      attachments
        .rows()
        .some(
          (row) => row.kind !== 'unknown' && row.kind !== 'reading' && row.kind !== 'uploading',
        );
    if (attachmentFailed || savingFailed() || archived()) {
      batch(() => {
        opening.set(null);
        if (attachmentFailed) autoSend.set(null);
      });
    }
  });
  effect(() => {
    const pending = autoSend();
    if (pending === null || sendBlockFor(false) || modelLoading()) return;
    untracked(() => {
      batch(() => {
        autoSend.set(null);
        opening.set(null);
        if (pending.first || draft() === pending.text)
          void send(pending.text, undefined, pending.first);
      });
    });
  });
  cleanup(() => {
    cancelScrollSave();
    unsubscribePredictionPrefs();
    unsubscribeHintStore();
    messagePrediction.dispose();
    if (draftReady() && pendingDraft !== null && !savingFailed()) {
      enqueuePendingDraft(true);
    }
    alive = false;
    baka.close();
    historyIdentity = {};
    navigation.set(null);
    transcriptRecovery.dispose();
    modelGeneration += 1;
    modelRead = null;
    overlay.disconnect();
    publishOverlay();
    props.detach(ownHandle);
    const stream = subscription;
    subscription = null;
    if (stream !== null) void stream.close().catch(() => {});
  });
  effect(() =>
    untracked(() => {
      void host
        .query('agent', 'pendingInteractions', { sessionId })
        .then((pending) => {
          if (alive && !interactionsFromStream && pending.revision >= interactions().revision)
            interactions.set(pending);
        })
        .catch(report);
      startTranscript();
      void (async () => {
        const loaded = await draftWriteQueue.load<
          Awaited<ReturnType<typeof loadDraft>>,
          ComposerDraftEdit
        >(host, sessionId, () => loadDraft(client));
        if (!alive) return;
        const stored = loaded.saved;
        draftRevision = stored.revision;
        persistedDraftText = stored.text;
        const resolved = resolveMountedDraftLoad(loaded);
        draft.set(resolved.text);
        quotes.set(resolved.quotes);
        attachments.restore(resolved.attachments);
        if (resolved.pendingDraft) {
          pendingDraft = resolved.pendingDraft;
        }
        if (resolved.recoveredFailedEdit && resolved.failedError !== undefined) {
          report(resolved.failedError, 'Could not save the draft.');
        }
        draftReady.set(true);
        const empty = !hasComposerContent(draft(), attachments.files(), quotes());
        const prefill = props.takePrefill?.(empty) ?? null;
        if (!empty || !prefill?.send) opening.set(null);
        if (prefill) {
          try {
            if (empty) {
              if (prefill.quotes?.length) quotes.set([...prefill.quotes]);
              changeDraft(prefill.text);
              for (const file of prefill.files ?? [])
                attachments.observeIntake(client.beginStagedUpload(file), () => {});
              props.focusComposer();
              if (prefill.send) {
                autoSend.set({ text: prefill.text, first: prefill.first });
              }
            }
          } finally {
            for (const file of prefill.files ?? []) file.dispose();
          }
        }
        void attachments.start();
        const operations = await pendingSends(client);
        if (!alive) return;
        unresolved.set(operations);
        receiptsKnown.set(true);
        if (operations.length) await recover();
      })().catch((reason) => {
        if (alive) opening.set(null);
        report(reason);
      });
    }),
  );

  // A hot-pooled conversation stays mounted while another session shows; an
  // external draft edit must be picked up when it is shown again. Typing that
  // starts while the reload is in flight is queued and saved on top of the
  // reloaded revision instead of racing it.
  let draftShown = untracked(props.visible);
  const reloadDraft = () => {
    if (
      !alive ||
      draftReloading() ||
      hasQueuedDraftWrite() ||
      pendingDraft !== null ||
      holding ||
      heldDraft !== null
    )
      return;
    const generation = ++draftReload;
    const previousQuotes = quotes();
    draftReloading.set(true);
    const task = (async () => {
      try {
        const stored = await loadDraft(client);
        if (generation !== draftReload) return;
        if (!alive) {
          if (pendingDraft !== null) {
            draftRevision = stored.revision;
            persistedDraftText = stored.text;
          }
          return;
        }
        const decision = decideDraftReload(
          draftRevision,
          stored.revision,
          pendingDraft !== null || draftWriteQueue.hasFailed(host, sessionId),
        );
        if (decision === 'ignore') return;
        if (decision === 'advance') {
          draftRevision = stored.revision;
          persistedDraftText = stored.text;
          const { quotes: next, limit } = reloadedDraftQuotes(
            previousQuotes,
            quotes(),
            stored.quotes ?? [],
          );
          if (limit)
            notice.set(
              limit === 'full'
                ? tr('Too many quotes')
                : tr(
                    'Forwarded messages exceed the draft limit. Remove a card or select fewer messages.',
                  ),
            );
          quotes.set(next);
          changeDraft(draft());
          return;
        }
        draftWriteQueue.clear(host, sessionId);
        batch(() => {
          draftRevision = stored.revision;
          persistedDraftText = stored.text;
          draft.set(stored.text);
          quotes.set(stored.quotes ?? []);
          attachments.restore(stored.attachments);
          savingFailed.set(false);
        });
      } catch (reason) {
        if (alive && generation === draftReload) report(reason);
      } finally {
        if (generation === draftReload) {
          draftReloadTask = null;
          draftReloading.set(false);
          if (alive) {
            if (pendingDraft !== null) startSave();
          } else if (pendingDraft !== null && !savingFailed()) {
            enqueuePendingDraft(true);
          }
        }
      }
    })();
    draftReloadTask = task;
    void task;
  };
  effect(() => {
    if (!props.visible()) {
      draftShown = false;
      if (draftReloading() && pendingDraft === null) {
        draftReload += 1;
        draftReloadTask = null;
        draftReloading.set(false);
      }
      return;
    }
    if (draftShown || !draftReady()) return;
    draftShown = true;
    untracked(reloadDraft);
  });

  const workerVisible = (sequence: number) =>
    platform.idiom === 'terminal' ||
    measuredChoicePlacement().get(`worker/${sequence}`) === 'visible';
  const workerJump = () => {
    const message = unreadWorker();
    if (
      !message?.turnId ||
      reading() !== 'chat' ||
      (visibleRows().has(bakaTurnRowKey(message.turnId)) && workerVisible(message.sequence))
    )
      return;
    return {
      visible: true,
      label: `${tr('Agent')} · ${summarizeTextExcerpt(message.workerResult!.title || tr('Task'), 18)}`,
      result: true,
      activate: () => {
        const target = replyToBakaMessage(message, sessionId, tr('Agent'), Date.now());
        if (target) void jumpToQuoteTarget(target);
      },
    };
  };
  const bakaReadTarget = computed(() =>
    nextBakaReadTarget(
      stableBakaTurns(),
      bakaReadThrough(),
      unreadWorker(),
      baka.latest(),
      baka.firstUnreadWorker(),
      baka.continuousFrom(),
    ),
  );
  let bakaReadInFlight = 0;
  let bakaReadFailedThrough = 0;
  let bakaReadVisit = 0;
  effect(() => {
    if (bakaView() !== 'baka') return;
    if (!props.visible() || !props.foreground()) {
      bakaReadVisit += 1;
      bakaReadFailedThrough = 0;
      return;
    }
    const latest = bakaReadTarget();
    if (
      latest === null ||
      latest.sequence <= bakaReadThrough() ||
      latest.sequence <= bakaReadInFlight ||
      latest.sequence === bakaReadFailedThrough ||
      chatVisit().phase !== 'reading'
    )
      return;
    const loadedRows = rows();
    const earliestRowTimestamp = loadedRows.find((row) => row.timestamp !== undefined)?.timestamp;
    const hasTurnInHistory =
      latest.turnId !== undefined &&
      (historyRows().byTurn.has(latest.turnId) || projection().turns.has(latest.turnId));
    if (
      !shouldAcknowledgeBakaReply({
        latest,
        workerVisible: latest.workerResult ? workerVisible(latest.sequence) : undefined,
        displayKeys: displayKeys(),
        visibleRows: visibleRows(),
        reading: reading(),
        ready: ready(),
        atHistoryTail: atHistoryTail(),
        historyFollowPaused: historyFollowPaused(),
        innerReaderOpen: innerReader() !== null,
        historyBelow: historyBelow(),
        navigating: navigation() !== null,
        running: runId() !== null,
        outboxReady: baka.outboxStatus() === 'ready',
        hasTurnInHistory,
        hasOlderHistory: historyWindow()?.before != null,
        earliestRowTimestamp,
      })
    )
      return;
    const through = latest.sequence;
    const visit = bakaReadVisit;
    bakaReadInFlight = through;
    void (async () => {
      const attempt = await host.control('markBakaRead', { sessionId, through });
      const reply = attempt.reply as OperationReply;
      if (reply.receipt.kind !== 'recorded' || reply.receipt.outcome.kind !== 'returned')
        throw new UiError('The read confirmation is still unknown.');
      if (reply.receipt.outcome.result.kind === 'failure')
        throw new Error(reply.receipt.outcome.result.diagnostic);
      if (through > bakaReadThrough()) localBakaReadThrough.set(through);
      if (bakaReadFailedThrough <= through) bakaReadFailedThrough = 0;
    })()
      .catch((reason) => {
        if (visit === bakaReadVisit && through > bakaReadThrough()) bakaReadFailedThrough = through;
        report(reason, 'Could not mark conversations as read.');
      })
      .finally(() => {
        if (bakaReadInFlight === through) bakaReadInFlight = 0;
      });
  });

  const historyAbove = signal(false);
  // Show "Latest" only when the reader paused following or content sits genuinely
  // past the follow threshold, avoiding false flashes from sub-threshold layout drift.
  const awayFromLatest = () => historyAwayFromEnd() || historyFollowPaused();
  const showHistoryLatest = () =>
    platform.idiom === 'desktop' && atHistoryTail() && !trajectoryRangeEscape()
      ? historyEnd.historyZone() === 'showLatest'
      : awayFromLatest();
  // At the end of a paused group there is nothing below to reach, only
  // following to resume, and nothing to follow once the run has ended.
  const pausedAtEnd = () =>
    !awayFromLatest() && innerReader() !== null && innerReader() === readerAtEnd();
  const railShown = () =>
    ready() &&
    hasRailRoom() &&
    navigationItems().length >=
      (importantReplies.latestByTurn().size ? 1 : platform.idiom === 'terminal' ? 2 : 4);
  const railInset = () =>
    platform.idiom !== 'terminal' && (railShown() || (canStar() && !exportSelectionActive()))
      ? railWidth() + 8
      : 0;
  // Landmark text is immutable at its history fence. Share in-flight lookups
  // when a reader revisits a mark while moving along the rail.
  const promptPreviews = new Map<string, Promise<string>>();
  const rail = () => (
    <TurnNavigation
      sections={leftTurnRail() ? sections : undefined}
      items={navigationItems}
      starredTarget={(key) => (importantReplies.latest(key) ? starredTurnTarget() : undefined)}
      active={visibleTurn}
      visible={visibleTurns}
      busy={navigatingTurn}
      reply={(item) => {
        if (bakaView() === 'baka') return bakaNavigationCardReply(item, baka.forTurn(item.turnKey));
        if (bakaView() !== 'ordinary') return undefined;
        if (item.anchor.kind === 'starred') return undefined;
        const reply = importantReplies.latest(item.turnKey);
        if (reply) return loadedReply(reply)?.text;
        const turn = projectedTurn(item.turnKey);
        const id = turn?.finalOutputIds.at(-1) ?? turn?.answerOutputIds.at(-1);
        return id ? currentRow(id)?.text : undefined;
      }}
      preview={async (item) => {
        const position = item.anchor.position;
        const row = historyRows().userRows.get(historyRowKey(position));
        const immediate = resolveNavigationPreviewSync(item, row);
        if (immediate !== null) return immediate;
        if (item.anchor.kind !== 'landmark') return item.label;
        const cacheKey = JSON.stringify([item.anchor.through, position]);
        let preview = promptPreviews.get(cacheKey);
        if (!preview) {
          preview = host
            .query('agent', 'historyPrompt', { sessionId, through: item.anchor.through, position })
            .then((prompt) => prompt?.text ?? item.label);
          if (promptPreviews.size >= 32) promptPreviews.delete(promptPreviews.keys().next().value!);
          promptPreviews.set(cacheKey, preview);
          void preview.catch(() => {
            if (promptPreviews.get(cacheKey) === preview) promptPreviews.delete(cacheKey);
          });
        }
        return preview;
      }}
      navigate={(item, mode) => {
        void navigateTurn(item, mode).catch(report);
      }}
      cancel={inputAction(cancelNavigation, navigatingTurn())}
    />
  );
  const turnToc = createTurnToc({
    enabled: () => !props.compact && ready() && reading() === 'chat',
    listRef: () => list,
    listWidth: historyWidth,
    viewportHeight: () => readingSize().height,
    railInset,
    leftRailInset: () => (leftTurnRail() ? railInset() : 0),
    atBottom: () => !historyBelow(),
    isTerminal: () => platform.idiom === 'terminal',
    rowTurnKey: entryTurn,
    turnOutputRowKeys: (turnKey) => {
      if (bakaView() === 'baka') {
        return baka.forTurn(turnKey).length > 0 ? [bakaTurnRowKey(turnKey)] : [];
      }
      const turn = projectedTurn(turnKey);
      if (!turn) return [];
      const ids = turn.finalOutputIds.length > 0 ? turn.finalOutputIds : turn.answerOutputIds;
      return ids.filter((id) => !currentRow(id)?.sourceCitation);
    },
    rowOutputSources: (rowKey) => {
      const bakaSources = bakaRowOutputSources(rowKey, (turnKey) => baka.forTurn(turnKey));
      if (bakaSources !== null) {
        return bakaSources;
      }
      if (rowStates.get(rowKey)?.sourceMode()) return [];
      const row = currentRow(rowKey);
      if (
        !row ||
        row.role !== 'assistant' ||
        row.field !== 'body' ||
        row.tool ||
        row.sourceCitation ||
        !hasTextPrefix(row)
      ) {
        return [];
      }
      return [
        {
          keyPrefix: '',
          text: row.text,
          streaming: row.closedAt === null || Boolean(row.preview),
        },
      ];
    },
    scrollToRow: (rowKey) => {
      const index = displayKeys().indexOf(rowKey);
      if (index < 0 || !list) return false;
      recordJumpDirection(index);
      list.scrollToIndex({ index, viewPosition: 0, viewOffset: historyInset(), animated: false });
      return true;
    },
    onBeforeJump: () => {
      cancelPendingRestore();
      cancelNavigation();
      cancelPlacing();
      pendingJumpToken = pendingJump.begin(historyEnd.offset);
      historyScrollInput = 'idle';
      batch(() => {
        historyFollowPaused.set(true);
        innerReader.set(null);
      });
    },
    onAfterJump: (settled) => {
      if (!settled) {
        pendingJump.clear();
        return;
      }
      const token = pendingJumpToken;
      if (!pendingJump.active()) return;
      const direction = pendingJump.resolve(historyEnd.offset);
      if (direction !== null) {
        historyDirection = direction;
        if (direction === 'before') {
          deferOlderUntilScroll = false;
          if (nearHistoryStart()) prefetchOlder();
        } else if (nearHistoryEnd()) {
          prefetchNewer();
        }
        return;
      }
      // Non-animated scrollToBlock updates core offset before the native Scroll ACK arrives.
      // Keep the origin across one frame so a delta.y === 0 ACK still records direction,
      // then clear it if no offset change occurred.
      requestAnimationFrame(() =>
        setTimeout(() => {
          pendingJump.clear(token);
        }, 0),
      );
    },
  });
  const sections = {
    items: turnToc.itemsForTurn,
    active: (key: string) => (turnToc.turnKey() === key ? turnToc.activeId() : null),
    select: (key: string, id: string) => {
      // The Baka outbox spans history pages; its synthetic row exists only on the
      // page containing this turn. Hold the full part/block ID across the load.
      if (bakaView() === 'baka' && !displayKeys().includes('baka/' + key)) {
        const anchor = navigationItems().find((item) => item.turnKey === key);
        if (anchor) void navigateTurn(anchor, 'select', id).catch(report);
      } else turnToc.jumpTo(id, key);
    },
  };
  const turnHasInlineSections = (key: string) => {
    if (!leftTurnRail() || props.compact || turnToc.mode().kind === 'docked') return false;
    if (railShown() && navigationItems().some((item) => item.turnKey === key)) return false;
    return sections.items(key).length > 0;
  };
  const turnHasSummaryRow = (key: string) => {
    if (displayEntry(`turn/${key}`)?.kind === 'summary') return true;
    if (displayEntry(quietGroupKey(key))?.kind === 'quietSummary') return true;
    for (const entry of entriesByKey.values()) {
      if (entry.kind === 'quietSummary' && entry.turnKeys.includes(key)) return true;
    }
    return false;
  };
  const inlineSections = (rowId: string) => {
    const key = entryTurn(rowId);
    if (!key || !turnHasInlineSections(key)) return false;
    if (sections.items(key)[0]?.rowKey !== rowId) return false;
    return !turnHasSummaryRow(key);
  };
  const transcriptSize = props.compact ? compactTranscriptSize() : undefined;
  const entryRow = (ownedKey: () => string, index: () => number) => {
    // NSH <List> reuses cells across entries; read ownedKey() reactively in every branch.
    const rowNode = signal<ViewRef | null>(null);
    const tocRow = computed(() => {
      if (props.compact) return undefined;
      const bound = turnToc.bindRow(ownedKey());
      cleanup(bound.dispose);
      return bound;
    });
    effect(() => {
      const bound = tocRow();
      const node = rowNode();
      if (bound && node) bound.onRef(node);
    });
    const rowHeightCell = rowHeights.createCell();
    effect(() => {
      const id = ownedKey();
      const carriedHeight = rowHeightCell.bind(id);
      if (carriedHeight !== undefined) {
        if (transcriptSize) transcriptSize.measure(id, carriedHeight);
        untracked(() => tocRow())?.onHeight(carriedHeight);
      }
      cleanup(() => rowHeightCell.unbind(id));
    });
    const currentEntry = () => displayEntry(ownedKey());
    const entryKind = computed(() => currentEntry()?.kind ?? null);
    const trajectoryTurnEntry = () => {
      const current = currentEntry();
      return current?.kind === 'trajectory-turn' ? current : null;
    };
    const trajectoryRequestEntry = () => {
      const current = currentEntry();
      return current?.kind === 'trajectory-request' ? current : null;
    };
    const trajectoryRecordEntry = () => {
      const current = currentEntry();
      return current?.kind === 'trajectory-record' ? current : null;
    };
    const sourcesEntry = () => {
      const current = currentEntry();
      return current?.kind === 'sources' ? current : null;
    };
    const quietSummaryEntry = () => {
      const current = currentEntry();
      return current?.kind === 'quietSummary' ? current : null;
    };
    const quietTurnEntry = () => {
      const current = currentEntry();
      return current?.kind === 'quietTurn' ? current : null;
    };
    const summaryEntry = () => {
      const current = currentEntry();
      return current?.kind === 'summary' ? current : null;
    };
    const processEntry = () => {
      const current = currentEntry();
      return current?.kind === 'process' ? current : null;
    };
    const callEntry = () => {
      const entry = currentEntry();
      return entry?.kind === 'call' ? entry : null;
    };
    const bakaEntry = () => {
      const current = currentEntry();
      return current?.kind === 'baka' ? current : null;
    };
    const rowEntry = () => {
      const current = currentEntry();
      return current?.kind === 'row' ? current : null;
    };
    const liveDoingFor = (
      targetTurnKey: string | null,
      activeGroups: () => readonly ProcessGroup[],
      allowPlaceholder = false,
    ) => {
      const running = runTurn();
      const isTargetRunning =
        (targetTurnKey !== null && targetTurnKey === running) || (allowPlaceholder && atWork());
      if (!isTargetRunning) return null;
      const live = activity();
      const activeTools = toolActivity().filter(
        (item) => (!runId() || item.runId === runId()) && (!running || item.turnId === running),
      );
      if (live.kind !== 'waiting_for_user' && live.kind !== 'retrying' && activeTools.length > 1) {
        return `${tr('Running tool')} · ${tr('{count} running', { count: activeTools.length })}`;
      }
      const tool = latestToolActivity(toolActivity(), runId(), running);
      if (live.kind === 'working' && !tool) {
        const open = activeGroups().findLast((group) => !group.closed);
        if (open && groupLatestIsThought(open, currentRow)) return tr('Analyzing the request');
      }
      return liveActivityTitle(
        live,
        tool,
        tool ? canonicalCallForTool(tool, activeGroups(), currentRow) : undefined,
        plugins,
      );
    };
    const liveLoaderStateFor = (
      targetTurnKey: string | null,
      activeGroups: () => readonly ProcessGroup[],
      allowPlaceholder = false,
    ) => {
      const running = runTurn();
      const isTargetRunning =
        (targetTurnKey !== null && targetTurnKey === running) || (allowPlaceholder && atWork());
      if (!isTargetRunning) return 'thinking' as const;
      const live = activity();
      if (live.kind === 'waiting_for_user' || live.kind === 'retrying') return 'waiting' as const;
      const tool = latestToolActivity(toolActivity(), runId(), running);
      if (tool) return 'working' as const;
      if (live.kind === 'thinking') return 'thinking' as const;
      const open = activeGroups().findLast((group) => !group.closed);
      if (open && groupLatestIsThought(open, currentRow)) return 'thinking' as const;
      return 'working' as const;
    };
    const renderQuietSummary = () => (
      <If when={quietSummaryEntry()}>
        {(currentGroup) => {
          const groupTurns = computed(() =>
            currentGroup()
              .turnKeys.map((turnKey) => projectedTurn(turnKey))
              .filter((turn): turn is TurnPresentation => turn !== undefined),
          );
          const groupsForTurn = (turnKey: string) =>
            (projectedSection(turnKey)?.entries ?? []).filter(
              (item): item is ProcessGroup => item.kind === 'process' && item.turnKey === turnKey,
            );
          const activeTurnKey = computed(() => {
            const running = runTurn();
            const keys = currentGroup().turnKeys;
            if (running !== null && keys.includes(running)) return running;
            return (
              groupTurns().findLast((turn) => turn.active && turnOutcome(turn) === null)?.turnKey ??
              null
            );
          });
          const activeGroups = () => {
            const turnKey = activeTurnKey();
            return turnKey ? groupsForTurn(turnKey) : [];
          };
          const joinsNext = computed(() => {
            const list = historyList();
            const nextIndex = index() + 1;
            if (nextIndex >= list.length) return false;
            const next = displayEntry(list.at(nextIndex));
            if (next?.kind === 'baka') {
              return (
                next.turnId === currentGroup().followedByBakaTurnId ||
                currentGroup().turnKeys.includes(next.turnId)
              );
            }
            return false;
          });
          return (
            <QuietRunSummary
              groupKey={currentGroup().key}
              joinsNext={joinsNext()}
              turns={groupTurns}
              groupsForTurn={groupsForTurn}
              row={currentRow}
              activePlaceholder={() => Boolean(currentGroup().activePlaceholder)}
              expanded={() => quietGroupState(currentGroup().key)()}
              doing={() =>
                liveDoingFor(
                  activeTurnKey(),
                  activeGroups,
                  Boolean(currentGroup().activePlaceholder),
                )
              }
              waiting={() =>
                (activeTurnKey() !== null || Boolean(currentGroup().activePlaceholder)) &&
                activity().kind === 'waiting_for_user'
              }
              recovery={() =>
                activeTurnKey() !== null || Boolean(currentGroup().activePlaceholder)
                  ? liveRecoveryLabel()
                  : null
              }
              loaderState={() =>
                liveLoaderStateFor(
                  activeTurnKey(),
                  activeGroups,
                  Boolean(currentGroup().activePlaceholder),
                )
              }
              toggle={(open) => {
                holdWhileOpen(currentGroup().key, open);
                if (!open) {
                  for (const turnKey of currentGroup().turnKeys) {
                    if (turnStates.get(turnKey)?.expanded() === true) {
                      turnStates.get(turnKey)?.expanded.set(false);
                    }
                    for (const group of groupsForTurn(turnKey)) {
                      groupStates.get(group.key)?.open.set(false);
                    }
                  }
                }
                animateDisclosure();
                quietGroupState(currentGroup().key).set(open);
              }}
              onOpenTrajectory={() => {
                const target =
                  currentGroup().turnKeys[0] ??
                  currentGroup().followedByBakaTurnId ??
                  currentGroup().turnKeys.at(-1);
                if (target) openTurnInTrajectory(target);
              }}
            />
          );
        }}
      </If>
    );
    const renderQuietTurn = () => (
      <If when={quietTurnEntry()}>
        {(currentItem) => {
          const resolvedTurn = () => projectedTurn(currentItem().turnKey);
          return (
            <If when={resolvedTurn()} else={<View />}>
              {(turn) => {
                const groups = computed(() =>
                  (projectedSection(currentItem().turnKey)?.entries ?? []).filter(
                    (item): item is ProcessGroup =>
                      item.kind === 'process' && item.turnKey === currentItem().turnKey,
                  ),
                );
                const isTurnRunning = () => {
                  const currentTurn = turn();
                  return currentTurn.active && turnOutcome(currentTurn) === null;
                };
                return (
                  <QuietTurnRow
                    turn={turn}
                    groups={groups}
                    row={currentRow}
                    index={() => currentItem().index}
                    total={() => currentItem().total}
                    replied={() => currentItem().replied}
                    running={isTurnRunning}
                    doing={() => liveDoingFor(currentItem().turnKey, groups)}
                    expanded={() => turnState(currentItem().turnKey).expanded() === true}
                    canFold={() => workFold(turn()) !== 'unavailable'}
                    toggle={(open) => {
                      const turnKey = currentItem().turnKey;
                      if (open) {
                        for (const group of groups()) groupStates.get(group.key)?.open.set(false);
                        if (turn().foldedWork) loadTurnWork(turnKey);
                      }
                      holdWhileOpen(turnKey, open);
                      animateDisclosure();
                      turnState(turnKey).expanded.set(open);
                    }}
                  />
                );
              }}
            </If>
          );
        }}
      </If>
    );
    const renderSummary = () => (
      <If when={summaryEntry()}>
        {(currentSummary) => {
          const resolvedTurn = () => projectedTurn(currentSummary().turnKey);
          return (
            <If when={resolvedTurn()} else={<View />}>
              {(turn) => {
                const joinsNext = computed(() => {
                  const list = historyList();
                  const nextIndex = index() + 1;
                  if (nextIndex >= list.length) return false;
                  const next = displayEntry(list.at(nextIndex));
                  if (next?.kind === 'baka') return next.turnId === currentSummary().turnKey;
                  if (next?.kind === 'quietSummary') return !quietGroupState(next.key)();
                  if (next?.kind !== 'summary') return false;
                  const nextTurn = projectedTurn(next.turnKey);
                  return nextTurn !== undefined && !turnExpanded(nextTurn);
                });
                const groups = computed(() =>
                  (projectedSection(currentSummary().turnKey)?.entries ?? []).filter(
                    (item): item is ProcessGroup =>
                      item.kind === 'process' && item.turnKey === currentSummary().turnKey,
                  ),
                );
                const work = computed(() =>
                  groups().flatMap((group) => {
                    const work = groupWork(group, currentRow);
                    return work ? [work] : [];
                  }),
                );
                const images = computed(() => {
                  const turnKey = currentSummary().turnKey;
                  const recorded =
                    turn().foldedWork?.images ??
                    (work().length ? work().flatMap((work) => work.images) : undefined);
                  return recorded
                    ? recorded.slice(-4).map(({ position, image }) => ({
                        key: `${historyRowKey(position)}/${image ?? 'content'}`,
                        position,
                        image: image ?? undefined,
                      }))
                    : turnImages(projectedSection(turnKey)?.rowsById.values() ?? [], turnKey);
                });
                const isBakaChat = () => reading() === 'chat' && bakaView() !== 'ordinary';
                const mergedHeader = computed(() => mergedBakaHeaderFor(currentSummary().key));
                return (
                  <TurnSummary
                    turn={turn}
                    state={turnState(currentSummary().turnKey)}
                    joinsNext={joinsNext()}
                    mergedHeader={mergedHeader}
                    groups={groups}
                    row={currentRow}
                    expanded={() => turnExpanded(turn())}
                    canFold={() => workFold(turn()) !== 'unavailable'}
                    hideCollapsedUsage={isBakaChat()}
                    onOpenTrajectory={
                      isBakaChat()
                        ? () => openTurnInTrajectory(currentSummary().turnKey)
                        : undefined
                    }
                    doing={() => liveDoingFor(currentSummary().turnKey, groups)}
                    waiting={() =>
                      currentSummary().turnKey === runTurn() &&
                      activity().kind === 'waiting_for_user'
                    }
                    recovery={() =>
                      currentSummary().turnKey === runTurn() ? liveRecoveryLabel() : null
                    }
                    loaderState={() => liveLoaderStateFor(currentSummary().turnKey, groups)}
                    images={{
                      sessionId,
                      through: () => latestKnown,
                      refs: images,
                      total: () =>
                        turn().foldedWork?.imageCount ??
                        (work().length
                          ? work().reduce((total, work) => total + work.imageCount, 0)
                          : undefined),
                      all: () => turnImageTools(currentSummary().turnKey),
                    }}
                    toggle={(open) => {
                      const turnKey = currentSummary().turnKey;
                      if (open) {
                        // Reopened work starts from its group rows again.
                        for (const group of groups()) groupStates.get(group.key)?.open.set(false);
                        if (turn().foldedWork) loadTurnWork(turnKey);
                      }
                      holdWhileOpen(turnKey, open);
                      animateDisclosure();
                      turnState(turnKey).expanded.set(open);
                    }}
                    hasToc={() => turnHasInlineSections(currentSummary().turnKey)}
                    toc={({ iconOnly }) => (
                      <If when={turnHasInlineSections(currentSummary().turnKey)}>
                        <InlineSections
                          turnKey={() => currentSummary().turnKey}
                          sections={sections}
                          align="end"
                          iconOnly={iconOnly}
                        />
                      </If>
                    )}
                  />
                );
              }}
            </If>
          );
        }}
      </If>
    );
    const renderProcess = () => (
      <If when={processEntry()}>
        {(currentProcess) => {
          const group = () => currentProcess().group;
          const resolvedTurn = () => projectedTurn(group().turnKey);
          return (
            <If when={resolvedTurn()} else={<View />}>
              {(turn) => {
                const tool = () =>
                  activeGroupToolActivity(
                    group(),
                    toolActivity(),
                    runId(),
                    group().turnKey === runTurn() ? runTurn() : null,
                    currentRow,
                  );
                effect(() => {
                  const currentGroup = group();
                  const id = currentGroup.workRowId;
                  if (id && groupState(currentGroup.key).open() && currentRow(id))
                    loadGroupSteps(currentGroup.key);
                });
                const liveTools = computed(() =>
                  toolActivity().filter((item) =>
                    group().members.some(
                      (member) =>
                        member.kind === 'activity' &&
                        member.toolUseId === item.toolUseId &&
                        group().toolIds.includes(item.toolUseId),
                    ),
                  ),
                );
                return (
                  <TurnPanel
                    nested={currentProcess().nested}
                    group={group}
                    turn={turn}
                    toolActivity={tool}
                    liveTools={liveTools}
                    toolProgress={toolProgress}
                    inspectTool={inspectToolInTrajectory}
                    state={groupState(group().key)}
                    row={currentRow}
                    rowState={rowState}
                    bindSearch={find.bindOwner}
                    highlightPreview={find.highlightPreview}
                    sessionId={sessionId}
                    through={() => latestKnown}
                    previewImage={props.previewImage}
                    previewTerminal={props.previewTerminal}
                    openLink={openLink}
                    senders={senders}
                    userScroll={() => {
                      cancelNavigation();
                      const id = group().workRowId;
                      const window = id && stepWindows.get(id);
                      if (window) window.seek = undefined;
                    }}
                    pageSteps={(direction) => loadGroupSteps(group().key, direction)}
                    hasMoreAfter={() => hasMoreGroupStepsAfter(group())}
                    revealTerminalGroup={
                      platform.idiom === 'terminal'
                        ? () =>
                            list?.scrollToIndex({
                              index: displayKeys().indexOf(ownedKey()),
                              viewPosition: 0,
                              animated: false,
                            })
                        : undefined
                    }
                    activity={activity}
                    viewport={readingSize}
                    reading={(away) => {
                      changedReadExposure();
                      const groupKey = group().key;
                      if (away) innerReader.set(groupKey);
                      else if (innerReader() === groupKey) innerReader.set(null);
                    }}
                    resumed={() => {
                      if (historyFollowPaused() && latestActivity()?.key === group().key)
                        resumeHistoryAtEnd(historyEnd.offset);
                    }}
                    settled={(atEnd) => {
                      const groupKey = group().key;
                      if (atEnd) readerAtEnd.set(groupKey);
                      else if (readerAtEnd() === groupKey) readerAtEnd.set(null);
                    }}
                  />
                );
              }}
            </If>
          );
        }}
      </If>
    );
    const renderBaka = () => (
      <If when={bakaEntry()}>
        {(currentBaka) => {
          const turnId = () => currentBaka().turnId;
          const bindSearch = computed(() => find.bindOwner(currentBaka().key));
          return (
            <BakaReply
              bakaChat={bakaMainChat}
              galleryOwner={(sequence) => `baka:${turnId()}:${sequence}`}
              hideFirstGroupHeader={() =>
                mergedSummaryHeaders().bakaTurnIdToSummaryKey.has(turnId())
              }
              mergedHeaderCollapsed={() => {
                const turn = projectedTurn(turnId());
                return turn !== undefined && !turnExpanded(turn);
              }}
              paneWidth={() => readingSize().width}
              retrySpec={bakaRetrySpec(turnId())}
              highlighted={() => highlightedAnchor() === currentBaka().key}
              conversationTitle={() => displayTitle() ?? undefined}
              multiSelect={batchExport.selection}
              bindToc={tocRow()?.bindTextView}
              bindSearch={bindSearch()}
              metrics={
                props.compact
                  ? (at) => {
                      const currentTurnId = turnId();
                      const model = historyRows()
                        .byTurn.get(currentTurnId)
                        ?.findLast(
                          (row) => row.model && row.timestamp !== undefined && row.timestamp <= at,
                        )?.model;
                      return replyMetrics({
                        model,
                        timing: projectedTurn(currentTurnId)?.timing ?? undefined,
                      });
                    }
                  : undefined
              }
              quote={(message, text) => quoteDraft(buildBakaQuote(turnId(), message, text))}
              reply={(message) => replyBakaMessage(turnId(), message)}
              highlightedSequence={highlightedBakaSequence}
              resolveReplyTarget={resolveUserReplyTarget}
              onJumpToUserMessage={(messageId) => void jumpToUserMessageById(messageId)}
              comment={(message, text) => commentDraft(buildBakaQuote(turnId(), message, text))}
              askBeside={
                sideActions && sideActions.canAskBaka(turnId())
                  ? (message, passage, anchorTop) =>
                      sideActions.askBaka(turnId(), message, passage, anchorTop)
                  : undefined
              }
              sideMarks={(message) => {
                const currentTurnId = turnId();
                const messageId = `baka/${message.sequence}`;
                const sideList = sideActions
                  ? sideActions
                      .marksForBakaMessage(currentTurnId, messageId)
                      .map(({ item, quotes }) => ({
                        id: item.id as string,
                        title: item.title as string,
                        quotes,
                        open: sideActions.shown() === item.id,
                      }))
                  : [];
                const pendingTexts = pendingSideQuotesForBakaMessage(
                  props.pendingSideQuotes?.() ?? [],
                  sessionId,
                  currentTurnId,
                  message.sequence,
                );
                const pendingList =
                  pendingTexts.length > 0
                    ? [
                        {
                          id: 'pending-side',
                          title: tr('Ask a side question'),
                          quotes: pendingTexts,
                          open: true,
                        },
                      ]
                    : [];
                const draftList = quotes()
                  .map((quote, index) => ({ quote, index }))
                  .filter(
                    ({ quote }) =>
                      !quote.isReply &&
                      quoteFromSession(quote, sessionId) &&
                      (quote.sourceMessageId
                        ? quote.sourceMessageId === messageId
                        : !!quote.sourceTurnId && quote.sourceTurnId === currentTurnId),
                  )
                  .map(({ quote, index }) => ({
                    id: `draft-quote:${index}`,
                    title: quote.note ?? tr('Quoted passage'),
                    quotes: [quote.text],
                    open: focusedQuote() === index,
                  }));
                return [...sideList, ...pendingList, ...draftList];
              }}
              openSide={(id) => {
                if (id === 'pending-side') return;
                if (id.startsWith('draft-quote:')) {
                  const idx = Number(id.slice('draft-quote:'.length));
                  if (Number.isInteger(idx) && idx >= 0 && idx < quotes().length) {
                    focusedQuote.set(idx);
                  }
                  return;
                }
                sideActions?.open(id);
              }}
              replyNotes={
                sideActions
                  ? (marked) => (
                      <SideNotes
                        questions={() =>
                          visibleSideNotes(
                            sideActions.askedForTurn(turnId()),
                            marked(),
                            sideActions.shown(),
                          )
                        }
                        shown={sideActions.shown}
                        open={sideActions.open}
                      />
                    )
                  : undefined
              }
              scrollTick={selectionScrollTick}
              openInvestigation={openWorker}
              imageSession={(target) =>
                reportedImageSession(historyRows().byTurn.get(turnId()) ?? [], target) ?? sessionId
              }
              messages={() => baka.forTurn(turnId())}
              sessionId={sessionId}
              onSubmitChoice={
                formerBaka()
                  ? undefined
                  : async (input: BakaChoiceRespondInput): Promise<BakaChoiceRespondResultLike> => {
                      const currentTurnId = turnId();
                      const result = await bakaChoiceActions.submit(input);
                      if (result.kind === 'resolved' || result.kind === 'already_resolved') {
                        patchBakaChoiceSettlement(
                          result.sequence,
                          result.choiceId,
                          result.resolution,
                          currentTurnId,
                        );
                      }
                      return result;
                    }
              }
              onDismissChoice={
                formerBaka()
                  ? undefined
                  : async (input: BakaChoiceDismissInput): Promise<BakaChoiceDismissResultLike> => {
                      const currentTurnId = turnId();
                      const result = await bakaChoiceActions.dismiss(input);
                      if (result.kind === 'dismissed' || result.kind === 'already_resolved') {
                        patchBakaChoiceSettlement(
                          result.sequence,
                          result.choiceId,
                          result.resolution,
                          currentTurnId,
                        );
                      }
                      return result;
                    }
              }
              openChoices={formerBaka() ? undefined : bakaOpenChoices}
              highlightedChoiceKey={formerBaka() ? undefined : highlightedChoiceKey}
              onNavigateChoice={
                formerBaka() ? undefined : (target) => void jumpToBakaChoice(target)
              }
              registerChoiceCardRef={formerBaka() ? undefined : registerChoiceCardRef}
              registerMessageRef={registerBakaMessageRef}
              previewImage={props.previewImage}
              openAttachment={props.openAttachment}
              openLink={openLink}
              userScroll={() => cancelNavigation()}
            />
          );
        }}
      </If>
    );
    const renderRow = () => (
      <If when={rowEntry()}>
        {(currentRowEntry) => {
          const resolvedRow = () => currentRow(currentRowEntry().rowId);
          return (
            <If when={resolvedRow()} else={<View />}>
              {(row) => {
                const rowId = () => currentRowEntry().rowId;
                const bindSearch = computed(() => find.bindOwner(rowId()));
                const bindToc = computed(() => {
                  const bound = tocRow();
                  const current = row();
                  return bound &&
                    current.role === 'assistant' &&
                    current.field === 'body' &&
                    !current.tool &&
                    !current.sourceCitation
                    ? bound.bindTextView
                    : undefined;
                });
                return (
                  <MessageRow
                    bakaChat={bakaMainChat}
                    paneWidth={readingRowWidth}
                    item={row}
                    retrySpec={rowRetrySpec(row)}
                    isLive={() => liveMotion.consumeEntrance(rowId())}
                    fillingPrefix={pendingPrefixFill}
                    conversationTitle={() => displayTitle() ?? undefined}
                    multiSelect={batchExport.selection}
                    multiSelectId={() => historySelectionId(rowId())}
                    compactChat={props.compact}
                    beside={props.side}
                    bindToc={bindToc()}
                    bindSearch={bindSearch()}
                    highlightPreview={find.highlightPreview}
                    hasSources={() => Boolean(currentRowEntry().sources?.length)}
                    sourcesOpen={() => isAnswerSourcesOpen(currentRowEntry().key)}
                    openSources={() => openAnswerSources(currentRowEntry().key)}
                    citations={() => currentRowEntry().citations}
                    highlighted={() => highlightedAnchor() === currentRowEntry().key}
                    importantReplies={canStar() ? importantReplies : undefined}
                    repeats={() => {
                      const item = displayEntry(rowId());
                      return item?.kind === 'row' ? (item.repeats ?? 1) : 1;
                    }}
                    toolMaxHeight={() => readingSize().height}
                    toolProgress={toolProgress}
                    inspectTool={inspectToolInTrajectory}
                    ownerKey={rowId}
                    galleryOwner={() => `row:${rowId()}`}
                    viewState={rowState(rowId())}
                    sessionId={sessionId}
                    through={() => latestKnown}
                    previewImage={props.previewImage}
                    openAttachment={props.openAttachment}
                    previewTerminal={props.previewTerminal}
                    openLink={openLink}
                    openSession={canOpenWorker() ? openWorker : undefined}
                    senders={senders}
                    userScroll={() => cancelNavigation()}
                    onOpen={(open) => holdWhileOpen(rowId(), open)}
                    onToolReading={(key) => {
                      if (
                        !alive ||
                        key !== rowId() ||
                        displayEntry(key)?.kind !== 'row' ||
                        !rowStates.get(key)?.expanded()
                      )
                        return;
                      innerReader.set(key);
                    }}
                    sideMarks={(row) => {
                      const sideList = sideActions
                        ? sideActions.marks(row).map(({ item, quotes }) => ({
                            id: item.id as string,
                            title: item.title as string,
                            quotes,
                            open: sideActions.shown() === item.id,
                          }))
                        : [];
                      const pendingTexts = pendingSideQuotesForRow(
                        props.pendingSideQuotes?.() ?? [],
                        sessionId,
                        row,
                      );
                      const pendingList =
                        pendingTexts.length > 0
                          ? [
                              {
                                id: 'pending-side',
                                title: tr('Ask a side question'),
                                quotes: pendingTexts,
                                open: true,
                              },
                            ]
                          : [];
                      const draftList = quotes()
                        .map((quote, index) => ({ quote, index }))
                        .filter(
                          ({ quote }) =>
                            !quote.isReply &&
                            quoteFromSession(quote, sessionId) &&
                            (quote.sourceMessageId
                              ? row.messageId === quote.sourceMessageId
                              : !!quote.sourceTurnId && row.turnId === quote.sourceTurnId),
                        )
                        .map(({ quote, index }) => ({
                          id: `draft-quote:${index}`,
                          title: quote.note ?? tr('Quoted passage'),
                          quotes: [quote.text],
                          open: focusedQuote() === index,
                        }));
                      return [...sideList, ...pendingList, ...draftList];
                    }}
                    onSideMarksMatch={
                      sideActions
                        ? (ids, owner) =>
                            reportRowMarks(
                              owner?.turnId ?? untracked(row).turnId,
                              owner?.rowKey ?? rowId(),
                              ids,
                            )
                        : undefined
                    }
                    openSide={(id) => {
                      if (id === 'pending-side') return;
                      if (id.startsWith('draft-quote:')) {
                        const idx = Number(id.slice('draft-quote:'.length));
                        if (Number.isInteger(idx) && idx >= 0 && idx < quotes().length) {
                          focusedQuote.set(idx);
                        }
                        return;
                      }
                      sideActions?.open(id);
                    }}
                    quoteMessage={quoteDraft}
                    commentMessage={commentDraft}
                    onJumpToQuote={(quote) => void jumpToQuoteTarget(quote)}
                    askSelection={
                      sideActions
                        ? (row, passage, anchorTop) => sideActions.ask(row, passage, anchorTop)
                        : undefined
                    }
                    canAskSelection={sideActions ? (row) => sideActions.canAsk(row) : undefined}
                    scrollTick={selectionScrollTick}
                    replyNotes={
                      sideActions
                        ? (row, marked) => (
                            <SideNotes
                              questions={() => {
                                const current = row();
                                const position = current.position;
                                return position
                                  ? visibleSideNotes(
                                      sideActions.asked(position),
                                      markedInTurn(current.turnId, marked()),
                                      sideActions.shown(),
                                    )
                                  : [];
                              }}
                              shown={sideActions.shown}
                              open={sideActions.open}
                            />
                          )
                        : undefined
                    }
                    finalActions={(
                      row,
                      ownerKey,
                      menu,
                      selection,
                      exporter,
                      trailingIcons,
                      onActionMenuOpenChange,
                    ) => (
                      <FinalActions
                        compact={props.compact}
                        exporter={exporter}
                        onMenuOpenChange={onActionMenuOpenChange}
                        conversationTitle={() => displayTitle() ?? undefined}
                        row={row}
                        ownerKey={ownerKey}
                        sessionId={sessionId}
                        through={() => latestKnown}
                        fork={props.side ? undefined : props.fork}
                        menu={menu}
                        selection={selection}
                        quote={quoteDraft}
                        comment={commentDraft}
                        side={sideActions}
                        trailingIcons={trailingIcons}
                        extra={
                          platform.idiom !== 'terminal' && props.regenerate ? (
                            <RegenerateInFork
                              menuOnly={props.compact}
                              row={() => loadedOpening(historyTurnKey(row()))}
                              sessionId={sessionId}
                              through={() => latestKnown}
                              menu={menu}
                              regenerate={props.regenerate!}
                            />
                          ) : undefined
                        }
                      />
                    )}
                    failureActions={
                      platform.idiom === 'terminal'
                        ? undefined
                        : (row) => (
                            // Only where the conversation ends in this failure.
                            <If when={run() !== 'running' && lastDisplayKey() === rowId()}>
                              <TurnRetry
                                row={() => loadedOpening(historyTurnKey(row()))}
                                sessionId={sessionId}
                                through={() => latestKnown}
                                blocked={() =>
                                  hasComposerContent(draft().trim(), attachments.files(), quotes())
                                    ? tr('Send or clear the draft first.')
                                    : (sendBlock()?.message ?? '')
                                }
                                send={async (text) => {
                                  await send(text);
                                }}
                              />
                            </If>
                          )
                    }
                    editMessage={
                      platform.idiom !== 'terminal' && !props.side
                        ? (row, ownerKey, menu) => (
                            <MessageEdit
                              archived={archived}
                              menuOnly={props.compact}
                              row={row}
                              ownerKey={ownerKey}
                              sessionId={sessionId}
                              through={() => latestKnown}
                              menu={menu}
                              inline={rowState(ownerKey()).edit!}
                            />
                          )
                        : undefined
                    }
                    messageEditor={
                      platform.idiom !== 'terminal' && !props.side
                        ? (row, ownerKey) => (
                            <MessageEditor
                              row={row}
                              ownerKey={ownerKey}
                              sessionId={sessionId}
                              through={() => latestKnown}
                              correct={(text, quote) => {
                                if (!props.visible())
                                  return uiMessage('Could not send the message.');
                                const failure = submitExternalPrompt(text, [quote]);
                                if (failure) return failure.reason;
                                ownHandle.jumpLatest(null);
                                return null;
                              }}
                              state={rowState(ownerKey()).edit!}
                            />
                          )
                        : undefined
                    }
                  />
                );
              }}
            </If>
          );
        }}
      </If>
    );
    return (
      <View
        ref={(node) => {
          rowNode.set(node);
        }}
        style={readingColumn}
        onLayout={({ bounds }) => {
          const id = ownedKey();
          rowHeightCell.measure(id, bounds.size.height);
          if (transcriptSize) transcriptSize.measure(id, bounds.size.height);
          tocRow()?.onHeight(bounds.size.height);
        }}
      >
        <If when={dayDividers().has(ownedKey())}>
          <DayDivider
            label={() => dayLabel(dayDividers().get(ownedKey()) ?? 0)}
            tight={unreadKey() === ownedKey()}
          />
        </If>
        <If when={unreadKey() === ownedKey()}>
          <NewDivider />
        </If>
        <If when={inlineSections(ownedKey())}>
          <View
            style={platform.idiom === 'terminal' ? undefined : { marginRight: -8, marginBottom: 4 }}
          >
            <InlineSections
              turnKey={() => entryTurn(ownedKey())!}
              sections={sections}
              align="end"
            />
          </View>
        </If>
        <If when={entryKind() === 'trajectory-turn'}>
          <If when={trajectoryTurnEntry()}>
            {(current) => (
              <TrajectoryTurn
                turn={() => projectedTurn(current().turnKey) ?? current().turn}
                turnIndex={() => current().turnIndex}
                recordCount={() => current().recordCount}
                opening={() => currentRow(current().rowId)}
                collapsed={() =>
                  !trajectoryFiltering() && trajectoryCollapsed().has(current().turnKey)
                }
                canFold={() => !trajectoryFiltering()}
                active={() => selectedTrajectory()?.turnKey === current().turnKey}
                dimmed={() =>
                  trajectoryRangeTurns() !== null && !trajectoryRangeTurns()!.has(current().turnKey)
                }
                toggle={inputAction(toggleTrajectoryTurn, current().turnKey)}
              />
            )}
          </If>
        </If>
        <If when={entryKind() === 'trajectory-request'}>
          <If when={trajectoryRequestEntry()}>
            {(current) => (
              <TrajectoryRequest
                request={() => current().request}
                requestIndex={() => current().requestIndex}
                selected={() => trajectorySelection() === current().key}
                activeTurn={() => selectedTrajectory()?.turnKey === current().turnKey}
                dimmed={() =>
                  trajectoryRangeKeys() !== null && !trajectoryRangeKeys()!.has(current().key)
                }
                hasFoldColumn={() => !trajectoryFiltering() && trajectoryParents().size > 0}
                select={inputAction(selectTrajectory, current().key)}
                onDoubleSelect={inputAction(openTrajectoryRequestExpanded, current().key)}
              />
            )}
          </If>
        </If>
        <If when={entryKind() === 'trajectory-record'}>
          <If when={trajectoryRecordEntry()}>
            {(current) => {
              const resolved = () => currentRow(current().rowId);
              return (
                <If when={resolved()} else={<View />}>
                  {(row) => (
                    <TrajectoryRecord
                      row={row}
                      timing={() => trajectoryData()?.toolTiming.get(current().rowId)}
                      selected={() => trajectorySelection() === current().key}
                      activeTurn={() =>
                        current().turnKey !== null &&
                        selectedTrajectory()?.turnKey === current().turnKey
                      }
                      dimmed={() =>
                        trajectoryRangeKeys() !== null && !trajectoryRangeKeys()!.has(current().key)
                      }
                      progress={() => (row().tool ? toolProgress(row().tool!.toolUseId) : null)}
                      select={inputAction(selectTrajectory, current().key)}
                      hasFoldColumn={() => !trajectoryFiltering() && trajectoryParents().size > 0}
                      canFold={() =>
                        !trajectoryFiltering() &&
                        current().toolKey !== undefined &&
                        trajectoryParents().has(current().toolKey!)
                      }
                      folded={() =>
                        current().toolKey !== undefined &&
                        trajectoryCollapsedTools().has(current().toolKey!)
                      }
                      subcallCount={() => current().subcallCount}
                      toggle={
                        current().toolKey
                          ? inputAction(toggleTrajectoryTool, current().toolKey!)
                          : undefined
                      }
                    />
                  )}
                </If>
              );
            }}
          </If>
        </If>
        <If when={entryKind() === 'sources'}>
          <If when={sourcesEntry()}>
            {(current) => {
              const label = tr('Sources');
              if (platform.idiom !== 'terminal')
                return (
                  <View style={{ alignItems: 'flex-start' }}>
                    <IconButton
                      label={label}
                      icon="globe"
                      selected={isAnswerSourcesOpen(current().key)}
                      onPress={() => openAnswerSources(current().key)}
                    />
                  </View>
                );
              const open = () => rowState(current().key).expanded();
              return (
                <View style={{ gap: 4 }}>
                  <Disclosure
                    label={label}
                    open={open()}
                    onPress={() => {
                      holdWhileOpen(current().key, !open());
                      animateDisclosure();
                      rowState(current().key).expanded.set(!open());
                    }}
                  >
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(useResolvedTheme()),
                        color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel')
                          .muted,
                      }}
                    >
                      {label}
                    </Text>
                  </Disclosure>
                  <If when={open()}>
                    <AnswerSourceList sources={() => current().sources} openLink={openLink} />
                  </If>
                </View>
              );
            }}
          </If>
        </If>
        <If when={entryKind() === 'quietSummary'}>{renderQuietSummary()}</If>
        <If when={entryKind() === 'quietTurn'}>{renderQuietTurn()}</If>
        <If when={entryKind() === 'summary'}>{renderSummary()}</If>
        <If when={entryKind() === 'process'}>{renderProcess()}</If>
        <If when={entryKind() === 'bakaWorking'}>
          <BakaWorking
            state={() => {
              if (run() === 'waiting' && retrying(quietWaits(execution()))) return 'thinking';
              const tool = latestToolActivity(toolActivity(), runId(), runTurn());
              return tool ? 'working' : 'thinking';
            }}
            detail={() => {
              const recovery = liveRecoveryLabel();
              if (run() === 'waiting' && retrying(quietWaits(execution())))
                return recovery ?? tr('Waiting to retry');
              if (props.compact && !ordinaryChat()) return recovery ?? '';
              const tool = latestToolActivity(toolActivity(), runId(), runTurn());
              return tool ? `${tool.name}` : (recovery ?? '');
            }}
          />
        </If>
        <If when={entryKind() === 'bakaNote'}>
          <BakaNote text={() => tr('Baka did not reply this time')} />
        </If>
        <If when={callEntry()}>
          {(entry) => <VoiceCallCard call={() => entry().call} load={baka.callPage} />}
        </If>
        <If when={entryKind() === 'baka'}>{renderBaka()}</If>
        <If when={entryKind() === 'row'}>{renderRow()}</If>
      </View>
    );
  };
  if (props.compact)
    return (
      <BodyImageGalleryProvider value={bodyGallery}>
        <View
          onFocusIn={() => focused.set(true)}
          onFocusOut={() => focused.set(false)}
          onLayout={({ bounds: frame }) => {
            readingSize.set(frame.size);
            readingSizeMeasured.set(true);
          }}
          style={{
            position: 'relative',
            flexShrink: 1,
            minHeight: 0,
            borderTopWidth: historyList().length && !props.side ? 1 : 0,
            borderTopColor: useResolvedTheme().colors.lineSoft,
          }}
        >
          <If when={platform.idiom === 'terminal' && find.active()}>
            <ConversationFindBar
              active={find.active}
              focusSeq={find.focusSeq}
              query={find.query}
              count={find.count}
              current={find.current}
              searching={find.searching}
              hasMore={find.hasMore}
              failed={find.failed}
              onChange={find.setQuery}
              onStep={find.step}
              onClose={find.close}
              onSearchHistory={
                props.openRecall
                  ? () => {
                      const currentQuery = find.query().trim();
                      find.close(false);
                      props.openRecall?.(currentQuery || undefined);
                    }
                  : undefined
              }
            />
          </If>
          <List
            ref={list}
            each={historyList()}
            alignment="bottom"
            estimatedItemSize={96}
            maintainVisibleContentPosition={
              historyFollowPaused() ? {} : { autoscrollToBottomThreshold: 32 }
            }
            style={{
              height: transcriptSize!.height(historyList().length, historyList().at),
              flexShrink: 1,
              minHeight: 0,
            }}
            contentStyle={{ paddingVertical: historyList().length ? historyPadding : 0 }}
            loadMoreAtStartThreshold={HISTORY_LOOKAHEAD_VIEWPORTS}
            onLoadMoreAtStart={prefetchOlder}
            onScrollDragStart={() => {
              stopPlacing();
              historyScrollInput = 'dragging';
            }}
            onScrollEnd={({ offset }) => {
              const next = compactScrollEndState(
                historyScrollInput,
                offset.y,
                historyEnd.offset,
                placingInterrupted,
              );
              historyScrollInput = next.scrollInput;
              placingInterrupted = next.interrupted;
            }}
            onScrollIntent={({ intent, delta }) => {
              if (compactScrollIntentCancelsPlacing(intent, delta, historyScrollInput))
                cancelPlacing();
              else stopPlacing();
              if (intent === 'end' && atHistoryTail()) resumeHistoryFollowing();
              else if (intent === 'scroll') {
                if (historyScrollInput !== 'dragging') historyScrollInput = 'pending';
                if ((delta ?? 0) > 0) resumeHistoryAtEnd(historyEnd.offset);
              }
              if (intent === 'start' || (intent === 'scroll' && (delta ?? 0) <= 0)) {
                deferOlderUntilScroll = false;
                if (nearHistoryStart()) prefetchOlder();
              }
            }}
            onScroll={(event) => {
              const scrolled = historyScrollInput !== 'idle';
              historyEnd.offset = event.offset.y;
              historyEnd.maxOffset = Math.max(0, event.contentSize.height - event.size.height);
              const movement = historyScrollMovement(
                event.offset.y,
                event.delta.y,
                historyEnd.maxOffset,
              );
              if (event.delta.y !== 0 && historyScrollInput === 'pending')
                historyScrollInput = 'idle';
              // Until the visit has settled, scrolling up means the user has picked a place.
              if (scrolled && movement < 0) {
                pausedAtUnread = false;
                if (
                  !props.side &&
                  (placingInterrupted || chatVisit().phase !== 'reading') &&
                  historyEnd.maxOffset - historyEnd.offset > historyEndTolerance
                )
                  historyFollowPaused.set(true);
              } else if (scrolled && movement > 0) resumeHistoryAtEnd(historyEnd.offset);
              if (scrolled && movement !== 0) placingInterrupted = false;
              selectionScrollTick.set(selectionScrollTick() + 1);
              changedReadExposure();
            }}
            onViewableItemsChange={(event) => {
              visibleRows.set(new Set(event.viewableItems.map((item) => item.item)));
              changedReadExposure();
            }}
          >
            {entryRow}
          </List>
          <If when={platform.idiom !== 'terminal' && find.active()}>
            <ConversationFindBar
              active={find.active}
              focusSeq={find.focusSeq}
              query={find.query}
              count={find.count}
              current={find.current}
              searching={find.searching}
              hasMore={find.hasMore}
              failed={find.failed}
              topOffset={() => historyInset() + 8}
              onChange={find.setQuery}
              onStep={find.step}
              onClose={find.close}
              onSearchHistory={
                props.openRecall
                  ? () => {
                      const currentQuery = find.query().trim();
                      find.close(false);
                      props.openRecall?.(currentQuery || undefined);
                    }
                  : undefined
              }
            />
          </If>
          <MessageSelectionBar controller={batchExport} />
          <If when={props.visible() && bodyGallery.viewing() !== null}>
            <ImageViewer
              images={bodyGallery.images}
              start={bodyGallery.viewing()!.id}
              close={bodyGallery.close}
            />
          </If>
        </View>
      </BodyImageGalleryProvider>
    );
  const headerWorkspace = computed(() =>
    resolveConversationHeaderWorkspace({
      isBakaHeader: isBakaHeader(),
      isTerminal: platform.idiom === 'terminal',
      empty: ownHandle.empty(),
      workspace: workspace(),
      files: props.files,
      filesOpener: props.filesOpener,
      stage: props.stage?.(),
    }),
  );
  let inspectorSlot: ViewRef | undefined;
  const inspectorShown = () =>
    !panel() && inspectorOpen() && !ownHandle.empty() && platform.idiom !== 'terminal';
  const inspectorDocked = () => inspectorShown() && inspectorSideBySide();
  const inspectorMotion = computed(() =>
    resolveInspectorPanelMotion(useResolvedTheme(), inspectorSideBySide() ? 'docked' : 'floating'),
  );
  let lastInspectorLayout = untracked(() => ({
    docked: inspectorDocked(),
    sideBySide: inspectorSideBySide(),
    empty: ownHandle.empty(),
  }));
  effect(() => {
    const next = {
      docked: inspectorDocked(),
      sideBySide: inspectorSideBySide(),
      empty: ownHandle.empty(),
    };
    const prev = lastInspectorLayout;
    lastInspectorLayout = next;
    if (inspectorShown()) inspectorMounted.set(true);
    if (
      prev.docked === next.docked ||
      prev.sideBySide !== next.sideBySide ||
      prev.empty !== next.empty ||
      platform.idiom === 'terminal' ||
      reduceMotion() ||
      !untracked(props.visible)
    ) {
      return;
    }
    inspectorSlot?.animateLayout(resolveInspectorLayoutTransition(useResolvedTheme(), next.docked));
  });
  const headerTitle = () =>
    displayTitle() === null
      ? tr('New conversation')
      : displayTitle() || tr('Untitled conversation');
  const homeRoom = () => permissions.snapshot()?.homeRoomSessionId;
  const backToRoom = () =>
    tr('Back to {name}', { name: permissions.snapshot()?.homeRoomTitle?.trim() || tr('Rooms') });
  const header = () => {
    return (
      <Header
        backToChat={reading() === 'trajectory' ? backToChat : undefined}
        title={headerTitle()}
        titleSlot={
          homeRoom() ? (
            <View style={{ flexDirection: 'row', alignItems: 'center', minWidth: 0, gap: 4 }}>
              <If when={props.openHomeRoom}>
                <Button
                  emphasis="subtle"
                  surface="panel"
                  accessibilityLabel={backToRoom()}
                  onPress={() => props.openHomeRoom!(homeRoom()!)}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'flex-start',
                    gap: 4,
                    minWidth: 0,
                    flexShrink: 1,
                  }}
                >
                  <Icon
                    name="back"
                    size={14}
                    color={
                      resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary
                    }
                  />
                  <Text
                    style={{
                      ...resolveSecondaryTextStyle(useResolvedTheme()),
                      flexShrink: 1,
                      color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel')
                        .secondary,
                      numberOfLines: 1,
                    }}
                  >
                    {backToRoom()}
                  </Text>
                </Button>
              </If>
              <Text
                style={{
                  minWidth: 0,
                  flexShrink: 1,
                  color: useResolvedTheme().colors.text,
                  fontWeight: FONT_WEIGHTS.medium,
                  numberOfLines: 1,
                }}
              >
                {headerTitle()}
              </Text>
              <IconButton
                size="sm"
                surface="panel"
                icon="conversation"
                label={tr('Move to Conversations')}
                disabled={familyActionsDisabled() || archived()}
                onPress={() =>
                  handleFamilyAction(
                    sessionActionTarget(permissions.snapshot()!),
                    'move_to_conversations',
                  )
                }
              />
            </View>
          ) : hasFamilyParent() ? (
            <SessionFamilyBreadcrumb
              sessionId={sessionId}
              title={headerTitle}
              parent={() => familyParent()!}
              siblings={familySiblings}
              onOpenChange={(next) => familySiblingsOpen.set(next)}
              openSession={openFamilySession}
              onSessionAction={props.changeSession ? handleFamilyAction : undefined}
              canOpenBeside={canOpenFamilyBeside}
              disabled={familyActionsDisabled}
              visible={props.visible}
            />
          ) : (
            props.bakaHeaderSlot?.()
          )
        }
        workspace={headerWorkspace().workspace}
        commands={props.commands}
        browser={props.browser()}
        files={headerWorkspace().files}
        toggleFiles={headerWorkspace().files ? props.toggleFiles : undefined}
        filesOpen={Boolean(headerWorkspace().files && props.filesOpen?.())}
        role={appliedRole()}
        filesOpener={headerWorkspace().filesOpener}
        inspector={
          platform.idiom === 'terminal' || ownHandle.empty()
            ? undefined
            : {
                open: inspectorOpen(),
                toggle: toggleInspector,
              }
        }
        stage={headerWorkspace().stage}
        actions={
          isBakaHeader() && props.restartBaka ? (
            <View style={{ flexDirection: 'row', gap: 4, alignItems: 'center' }}>
              <If when={!bakaMainChat() && props.openAutomations}>
                <SessionAutomationsBadge
                  sessionId={sessionId}
                  open={() => props.openAutomations?.(sessionId)}
                />
              </If>
              <DiscoveryPanel
                host={host}
                sessionId={sessionId}
                selection={() => discoverySelection()}
                openWorker={openWorker}
                chooseModel={() => props.chooseModel?.()}
              />
              <BakaRestart restart={props.restartBaka} />
            </View>
          ) : platform.idiom !== 'terminal' ? (
            <View style={{ flexDirection: 'row', gap: 4, alignItems: 'center' }}>
              <If when={props.openAutomations}>
                <SessionAutomationsBadge
                  sessionId={sessionId}
                  open={() => props.openAutomations?.(sessionId)}
                />
              </If>
              <SessionFamilyTrigger
                children={familyChildren}
                activeChildren={familyActiveChildren}
                totalCount={familyActiveChildren.totalCount}
                onOpenChange={(next) => familyChildrenOpen.set(next)}
                workspacePath={() => workspace()}
                openSession={openFamilySession}
                onSessionAction={props.changeSession ? handleFamilyAction : undefined}
                canOpenBeside={canOpenFamilyBeside}
                disabled={familyActionsDisabled}
                visible={props.visible}
              />
            </View>
          ) : undefined
        }
        views={
          platform.idiom === 'terminal' || ownHandle.empty() ? undefined : (
            <ViewSegmentGroup>
              <ViewSegment
                label={tr('Chat')}
                selected={reading() === 'chat'}
                onPress={inputAction(chooseReading, { owner: sessionId, mode: 'chat' })}
              />
              <ViewSegment
                label={tr('Trajectory')}
                selected={reading() === 'trajectory'}
                onPress={inputAction(chooseReading, { owner: sessionId, mode: 'trajectory' })}
              />
            </ViewSegmentGroup>
          )
        }
        overflowItems={
          platform.idiom === 'terminal' || ownHandle.empty() ? undefined : (
            <MenuItem
              label={reading() === 'chat' ? tr('Trajectory') : tr('Chat')}
              onSelect={inputAction(chooseReading, {
                owner: sessionId,
                mode: reading() === 'chat' ? 'trajectory' : 'chat',
              })}
            />
          )
        }
      />
    );
  };
  return (
    <BodyImageGalleryProvider value={bodyGallery}>
      <View
        onFocusIn={() => focused.set(true)}
        onFocusOut={() => focused.set(false)}
        style={{
          flex: ownHandle.empty() ? 0 : 1,
          flexBasis: 'auto',
          flexShrink: 0,
          minHeight: 0,
          backgroundColor: useResolvedTheme().surfaces.panel.background,
          opacity: arriving,
        }}
      >
        <If when={!floatingBaka()}>{header()}</If>
        <View
          style={{
            // The desktop's header holds these views.
            display: ownHandle.empty() || platform.idiom !== 'terminal' ? 'none' : 'flex',
            flexDirection: 'row',
            flexWrap: 'wrap',
            paddingHorizontal: 16,
            gap: 8,
            paddingVertical: 4,
            borderBottomWidth: 1,
            borderBottomColor: useResolvedTheme().colors.surface,
          }}
        >
          <Button
            emphasis="subtle"
            surface="panel"
            role="tab"
            accessibilityLabel={tr('Chat')}
            selected={reading() === 'chat'}
            style={{
              ...resolveToolbarControlStyle(useResolvedTheme()),
              backgroundColor: 'transparent',
            }}
            onPress={inputAction(chooseReading, {
              owner: sessionId,
              mode: 'chat',
            })}
            hoverStyle={{ backgroundColor: useResolvedTheme().colors.surface }}
            focusVisibleStyle={{ backgroundColor: useResolvedTheme().colors.raised }}
            activeStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
          >
            <Text
              style={{
                color:
                  reading() === 'chat'
                    ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel', {
                        includeSelected: true,
                      }).accent
                    : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel', {
                        includeSelected: true,
                      }).muted,
                fontWeight: reading() === 'chat' ? FONT_WEIGHTS.bold : FONT_WEIGHTS.regular,
              }}
            >
              {tr('Chat')}
            </Text>
          </Button>
          <Button
            emphasis="subtle"
            surface="panel"
            role="tab"
            accessibilityLabel={tr('Trajectory')}
            selected={reading() === 'trajectory'}
            style={{
              ...resolveToolbarControlStyle(useResolvedTheme()),
              backgroundColor: 'transparent',
            }}
            onPress={inputAction(chooseReading, {
              owner: sessionId,
              mode: 'trajectory',
            })}
            hoverStyle={{ backgroundColor: useResolvedTheme().colors.surface }}
            focusVisibleStyle={{ backgroundColor: useResolvedTheme().colors.raised }}
            activeStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
          >
            <Text
              style={{
                color:
                  reading() === 'trajectory'
                    ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel', {
                        includeSelected: true,
                      }).accent
                    : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel', {
                        includeSelected: true,
                      }).muted,
                fontWeight: reading() === 'trajectory' ? FONT_WEIGHTS.bold : FONT_WEIGHTS.regular,
              }}
            >
              {tr('Trajectory')}
            </Text>
          </Button>
        </View>
        <View
          onLayout={({ bounds }) => {
            trajectoryContainerWidth.set(bounds.size.width);
            trajectorySideBySide.set(platform.idiom !== 'terminal' && bounds.size.width >= 760);
            inspectorSideBySide.set(platform.idiom !== 'terminal' && bounds.size.width >= 860);
          }}
          style={{
            position: 'relative',
            display: ownHandle.empty() ? 'none' : 'flex',
            flex: 1,
            flexDirection:
              selectedTrajectory() !== null && trajectoryContainerLayout().kind === 'sheet'
                ? 'column'
                : 'row',
            minHeight: 0,
            width: '100%',
          }}
        >
          <View
            style={{
              flex: 1,
              flexDirection: 'column',
              minHeight: 0,
              minWidth: 0,
              width: '100%',
            }}
          >
            <Presence
              when={reading() === 'trajectory'}
              {...resolveReadingMotion(useResolvedTheme())}
              style={
                reading() === 'trajectory'
                  ? { flexShrink: 0 }
                  : { position: 'absolute', top: 0, left: 0, right: 0, pointerEvents: 'none' }
              }
            >
              <TrajectoryToolbar
                capsuleInset={capsuleInset()}
                query={trajectoryQuery}
                search={(value) => trajectoryQuery.set(value)}
                durationMode={trajectoryDurationMode}
                toggleDurationMode={() => {
                  trajectoryDurationMode.set(!trajectoryDurationMode());
                  selectTrajectoryRange(null);
                }}
                allCollapsed={allTrajectoryTurnsCollapsed}
                canFold={() => !trajectoryFiltering() && trajectoryTurns().length > 0}
                toggleAll={() =>
                  trajectoryCollapsed.set(
                    new Set(allTrajectoryTurnsCollapsed() ? [] : trajectoryTurns()),
                  )
                }
                canFoldSubcalls={() => !trajectoryFiltering() && trajectoryParents().size > 0}
                subcallsCollapsed={allTrajectorySubcallsCollapsed}
                toggleSubcalls={() =>
                  trajectoryCollapsedTools.set(
                    new Set(allTrajectorySubcallsCollapsed() ? [] : trajectoryParents()),
                  )
                }
                hasOlder={() => historyWindow()?.before != null}
                loadOlder={loadOlder}
                hasRange={() => trajectoryResolvedRange() !== null}
                clearRange={() => selectTrajectoryRange(null)}
              />
              <TrajectoryOverview
                timeline={trajectoryOverview}
                selection={trajectoryRange}
                select={selectTrajectoryRange}
                jump={jumpTrajectoryEntry}
                selectedKey={trajectorySelection}
                searchMatches={trajectorySearchKeys}
              />
            </Presence>
            <If when={platform.idiom === 'terminal' && find.active()}>
              <ConversationFindBar
                active={find.active}
                focusSeq={find.focusSeq}
                query={find.query}
                count={find.count}
                current={find.current}
                searching={find.searching}
                hasMore={find.hasMore}
                failed={find.failed}
                onChange={find.setQuery}
                onStep={find.step}
                onClose={find.close}
                onSearchHistory={
                  props.openRecall
                    ? () => {
                        const currentQuery = find.query().trim();
                        find.close(false);
                        props.openRecall?.(currentQuery || undefined);
                      }
                    : undefined
                }
              />
            </If>
            <View
              onLayout={({ bounds }) => historyWidth.set(bounds.size.width)}
              style={{
                flex: 1,
                minHeight: 0,
                flexDirection: 'row',
                paddingLeft: leftTurnRail() ? railInset() : 0,
                paddingRight: leftTurnRail() ? 0 : railInset(),
              }}
            >
              <List
                ref={list}
                onLayout={({ bounds: frame }) => {
                  historyEnd.onLayout(frame.size);
                  fillReadingViewport();
                  if (pendingTrajectoryAnchor !== null && reading() === 'trajectory') {
                    const index = displayKeys().indexOf(pendingTrajectoryAnchor);
                    pendingTrajectoryAnchor = null;
                    if (index >= 0)
                      list?.scrollToIndex({ index, viewPosition: 0, animated: false });
                  }
                  flushPendingChatChoiceJump();
                  changedReadExposure();
                  turnToc.onViewportChange();
                }}
                onContentSizeChange={({ size }) => {
                  historyEnd.onContentSizeChange(size.height);
                  fillReadingViewport();
                }}
                each={historyList()}
                initialScrollAtEnd={!opensAwayFromTail}
                loadMoreAtStartThreshold={HISTORY_LOOKAHEAD_VIEWPORTS}
                onLoadMoreAtStart={prefetchOlder}
                onScrollDragStart={() => {
                  cancelPendingChoiceJump();
                  cancelPendingRestore();
                  stopPlacing();
                  pendingJump.clear();
                  turnToc.cancelPendingJump();
                  cancelNavigation();
                  historyScrollInput = 'dragging';
                  historyDirection = null;
                }}
                onScrollEnd={({ offset }) => {
                  // Native scroll-end can arrive ahead of the last offset report.
                  if (historyScrollInput !== 'idle')
                    historyScrollInput = offset.y === historyEnd.offset ? 'idle' : 'pending';
                  void captureScrollPosition();
                }}
                onScrollIntent={(event) => {
                  cancelPendingChoiceJump();
                  cancelPendingRestore();
                  stopPlacing();
                  pendingJump.clear();
                  turnToc.cancelPendingJump();
                  if (event.intent === 'start') void navigateStart().catch(report);
                  else {
                    cancelNavigation();
                    if (event.intent === 'scroll') {
                      if (historyScrollInput !== 'dragging') historyScrollInput = 'pending';
                      if (event.delta === undefined || event.delta === 0) return;
                      historyDirection = event.delta > 0 ? 'after' : 'before';
                      if (historyDirection === 'before') {
                        deferOlderUntilScroll = false;
                        if (nearHistoryStart()) prefetchOlder();
                      } else {
                        if (nearHistoryEnd()) prefetchNewer();
                        resumeHistoryAtEnd(historyEnd.offset);
                      }
                    } else if (atHistoryTail()) {
                      followLatestActivity();
                      resumeHistoryFollowing();
                    } else ownHandle.jumpLatest(null);
                  }
                }}
                onBlur={() => {
                  // Latest returns to editing immediately; its expected blur does
                  // not revoke the pending history read or later steal focus back.
                  if (navigation()?.kind !== 'tail') cancelNavigation();
                }}
                onViewableItemsChange={(event) => {
                  const turns = new Set<string>();
                  const keys = event.viewableItems.map(({ item }) => {
                    const turn = entryTurn(item);
                    if (turn !== null) turns.add(turn);
                    return item;
                  });
                  if (turns.size > 0) {
                    visibleTurns.set(turns);
                  }
                  visibleRows.set(new Set(keys));
                  changedReadExposure();
                  turnToc.onVisibleRowsChange(keys);
                }}
                estimatedItemSize={
                  reading() === 'trajectory' ? (platform.idiom === 'terminal' ? 16 : 32) : 96
                }
                maintainVisibleContentPosition={
                  atHistoryTail() &&
                  !historyFollowPaused() &&
                  innerReader() === null &&
                  selectedTrajectory() === null &&
                  (reading() !== 'trajectory' || trajectoryResolvedRange() === null) &&
                  navigation() === null
                    ? { autoscrollToBottomThreshold: historyFollowThreshold }
                    : {}
                }
                fadingEdgeLength={historyInset() ? { start: 32 } : undefined}
                // The list spans the margins too, so the wheel scrolls it anywhere
                // beside the reading column; the opposite content inset keeps that
                // column centered in the window.
                contentStyle={{
                  paddingLeft: leftTurnRail() ? 0 : railInset(),
                  paddingRight: leftTurnRail() ? railInset() : 0,
                  paddingTop: historyInset(),
                  paddingBottom: historyPadding,
                }}
                style={{ flex: 1, minHeight: 0 }}
                onScroll={(event) => {
                  const offset = event.offset.y;
                  // Programmatic jumps and native prepend corrections must not
                  // change whether the reader is following the live tail.
                  const scrolled = historyScrollInput !== 'idle';
                  if (event.size.height > 0) historyLayoutMeasured = true;
                  const previousOffset = historyEnd.offset;
                  const distance = historyEnd.onScroll(event);
                  const movement = historyScrollMovement(
                    offset,
                    event.delta.y,
                    historyEnd.maxOffset,
                  );
                  historyAbove.set(offset > 1);
                  if (untracked(bakaOpenChoices).length > 0 || untracked(unreadWorker)) {
                    choiceScrollTick.set(untracked(choiceScrollTick) + 1);
                  }
                  if (event.delta.y !== 0 && historyScrollInput === 'pending')
                    historyScrollInput = 'idle';
                  let jumpDirection: 'before' | 'after' | null = null;
                  if (scrolled) {
                    pendingJump.clear();
                  } else {
                    jumpDirection = pendingJump.resolve(offset);
                  }
                  if (scrolled && movement !== 0) {
                    historyDirection = movement > 0 ? 'after' : 'before';
                    if (movement < 0) deferOlderUntilScroll = false;
                  } else if (jumpDirection !== null) {
                    historyDirection = jumpDirection;
                    if (jumpDirection === 'before') deferOlderUntilScroll = false;
                  }
                  if (scrolled && movement < 0) {
                    pausedAtUnread = false;
                    if (distance > historyEndTolerance) historyFollowPaused.set(true);
                  } else if (scrolled && movement > 0) resumeHistoryAtEnd(offset);
                  const effectiveDelta = scrolled ? movement : offset - previousOffset;
                  if (historyDirection === null) fillReadingViewport();
                  else if (
                    (scrolled || historyDirection === 'before') &&
                    effectiveDelta < 0 &&
                    nearHistoryStart()
                  )
                    prefetchOlder();
                  else if (
                    (scrolled || historyDirection === 'after') &&
                    effectiveDelta > 0 &&
                    nearHistoryEnd()
                  )
                    prefetchNewer();
                  const reader = innerReader();
                  const row = reader === null ? undefined : currentRow(reader);
                  const toolReader =
                    reader !== null &&
                    displayEntry(reader)?.kind === 'row' &&
                    (row?.tool != null ||
                      row?.role === 'tool_call' ||
                      row?.role === 'tool_result') &&
                    rowStates.get(reader)?.expanded() === true;
                  if (
                    reader !== null &&
                    !groupStates.get(reader)?.list &&
                    !toolReader &&
                    distance <= historyEndTolerance
                  )
                    innerReader.set(null);
                  selectionScrollTick.set(selectionScrollTick() + 1);
                  changedReadExposure();
                  turnToc.onScroll();
                  scheduleScrollSave();
                }}
                empty={
                  <If
                    when={showHistoryLoading()}
                    else={
                      <If when={ready() && reading() === 'trajectory'}>
                        <View style={{ ...readingColumn, paddingVertical: 12 }}>
                          <Text
                            style={{
                              ...resolveSecondaryTextStyle(useResolvedTheme()),
                              color: useResolvedTheme().colors.muted,
                            }}
                          >
                            {trajectoryFiltering()
                              ? tr('No matching execution records')
                              : tr('No execution records')}
                          </Text>
                        </View>
                      </If>
                    }
                  >
                    <ConversationSkeleton delay={0} label={tr('Loading session history…')} />
                  </If>
                }
              >
                {entryRow}
              </List>
              <If when={platform.idiom !== 'terminal' && !historyInset() && historyAbove()}>
                <HistoryEdgeFade inset={railInset} />
              </If>
              <If when={platform.idiom !== 'terminal' && historyBelow()}>
                <HistoryEdgeFade inset={railInset} bottom />
              </If>
              <If when={turnToc.shown() && (!leftTurnRail() || turnToc.mode().kind === 'docked')}>
                <View
                  style={[
                    {
                      position: 'absolute',
                      top: 0,
                      bottom: 0,
                      left: 0,
                    },
                    { pointerEvents: 'box-none', flexDirection: 'row' },
                  ]}
                >
                  <MarkdownToc
                    turnKey={turnToc.turnKey}
                    items={turnToc.items}
                    active={turnToc.activeId}
                    mode={turnToc.mode}
                    select={(item) => turnToc.jumpTo(item.id)}
                  />
                </View>
              </If>
              <If when={railShown()}>
                <View
                  style={[
                    platform.idiom === 'terminal'
                      ? { width: railWidth() }
                      : {
                          position: 'absolute',
                          top: 0,
                          bottom: 0,
                          ...(leftTurnRail() ? { left: 8 } : { right: 8 }),
                        },
                    { pointerEvents: 'box-none', flexDirection: 'row' },
                  ]}
                >
                  {rail()}
                </View>
              </If>
              <If when={platform.idiom !== 'terminal' && find.active()}>
                <ConversationFindBar
                  active={find.active}
                  focusSeq={find.focusSeq}
                  query={find.query}
                  count={find.count}
                  current={find.current}
                  searching={find.searching}
                  hasMore={find.hasMore}
                  failed={find.failed}
                  topOffset={() => historyInset() + 8}
                  rightOffset={() => (!leftTurnRail() && railShown() ? railWidth() + 16 : 12)}
                  onChange={find.setQuery}
                  onStep={find.step}
                  onClose={find.close}
                  onSearchHistory={
                    props.openRecall
                      ? () => {
                          const currentQuery = find.query().trim();
                          find.close(false);
                          props.openRecall?.(currentQuery || undefined);
                        }
                      : undefined
                  }
                />
              </If>
              <View
                style={[
                  {
                    position: 'absolute',
                    top: 0,
                    bottom: 0,
                    left: railInset(),
                    right: railInset(),
                  },
                  { pointerEvents: 'box-none' },
                ]}
              >
                <ReturnToLatest
                  visible={
                    showHistoryLatest() ||
                    (innerReader() !== null && (!pausedAtEnd() || run() === 'running'))
                  }
                  paused={pausedAtEnd()}
                  activate={inputAction(() => {
                    returnJumpTarget.set(null);
                    turnToc.cancelPendingJump();
                    ownHandle.jumpLatest(null);
                  }, null)}
                  returnPrevious={
                    platform.idiom === 'terminal'
                      ? undefined
                      : (workerJump() ?? {
                          visible: returnJumpTarget() !== null,
                          label: tr('Return to previous position'),
                          activate: () => void restoreReturnJumpTarget(),
                        })
                  }
                />
              </View>
            </View>
            <Each of={compacting() === null ? [] : [compacting()!]} key={(progress) => progress.id}>
              {(progress) => (
                <View style={{ paddingLeft: railInset() }}>
                  <View style={[readingColumn, { paddingRight: 16 }]}>
                    <CompactionDivider state="running" startedAt={() => progress().startedAt} />
                  </View>
                </View>
              )}
            </Each>
            <If
              when={
                compacting() === null &&
                liveRecoveryLabel() !== null &&
                !hasInlineRecoveryIndicator() &&
                run() !== 'idle' &&
                run() !== 'loading'
              }
            >
              <View style={{ paddingLeft: railInset() }}>
                <View style={[readingColumn, { paddingRight: 16 }]}>
                  <NoteDivider label={liveRecoveryLabel()!} />
                </View>
              </View>
            </If>
            <ConversationSelectionBar
              controller={batchExport}
              enabled={supportsForwarding() && reading() === 'chat'}
              sessionId={sessionId}
              title={displayTitle}
              through={() => latestKnown}
              collect={collectSelectedConversationItems}
              destinations={props.forwardDestinations}
            />
          </View>
          <Each
            of={selectedTrajectory() === null ? [] : [selectedTrajectory()!]}
            key={(item) => (item.kind === 'trajectory-request' ? 'trajectory-request' : item.key)}
          >
            {(item) => {
              const selected = item();
              const details =
                selected.kind === 'trajectory-request' ? (
                  <TrajectoryRequestInspector
                    sessionId={sessionId}
                    request={() => {
                      const current = selectedTrajectory();
                      return current?.kind === 'trajectory-request'
                        ? current.request
                        : selected.request;
                    }}
                    requestIndex={() => {
                      const current = selectedTrajectory();
                      return current?.kind === 'trajectory-request'
                        ? current.requestIndex
                        : selected.requestIndex;
                    }}
                    locator={selectedTrajectoryRequestLocator}
                    contextStore={requestContextStore}
                    activeTab={trajectoryRequestTab}
                    onSelectTab={(tab) => trajectoryRequestTab.set(tab)}
                    expanded={() => trajectoryContainerLayout().kind === 'expanded'}
                    onToggleExpand={toggleTrajectorySurfaceMode}
                    previewImage={props.previewImage}
                    close={closeTrajectoryInspector}
                  />
                ) : (
                  <TrajectoryInspector
                    senders={senders}
                    row={() => currentRow(selected.rowId)!}
                    rowId={selected.rowId}
                    timing={() => trajectoryData()?.toolTiming.get(selected.rowId)}
                    sessionId={sessionId}
                    through={() => latestKnown}
                    previewImage={props.previewImage}
                    previewTerminal={props.previewTerminal}
                    openLink={openLink}
                    toolProgress={toolProgress}
                    maxHeight={() => Math.max(32, readingSize().height - 80)}
                    close={closeTrajectoryInspector}
                  />
                );
              return (
                <If
                  when={trajectoryContainerLayout().kind === 'expanded'}
                  else={
                    <View
                      style={{
                        width:
                          trajectoryContainerLayout().kind === 'docked'
                            ? (trajectoryContainerLayout() as { kind: 'docked'; width: number })
                                .width
                            : '100%',
                        height:
                          trajectoryContainerLayout().kind === 'docked'
                            ? '100%'
                            : (
                                trajectoryContainerLayout() as {
                                  kind: 'sheet';
                                  height: '48%' | '78%';
                                }
                              ).height,
                        flexDirection:
                          trajectoryContainerLayout().kind === 'docked' ? 'row' : 'column',
                        flexShrink: 0,
                        minHeight: 0,
                        borderTopWidth:
                          trajectoryContainerLayout().kind === 'sheet'
                            ? useResolvedTheme().geometry.lineWidth
                            : 0,
                        borderTopColor: useResolvedTheme().colors.lineSoft,
                      }}
                    >
                      <If when={trajectoryContainerLayout().kind === 'docked'}>
                        <View
                          {...trajectoryResizePan.panHandlers}
                          style={{
                            width: 6,
                            height: '100%',
                            flexShrink: 0,
                            alignItems: 'flex-start',
                            justifyContent: 'center',
                            cursor: 'col-resize',
                            backgroundColor: useResolvedTheme().surfaces.panel.background,
                          }}
                        >
                          <View
                            style={{
                              width: useResolvedTheme().geometry.lineWidth,
                              height: '100%',
                              backgroundColor: trajectoryResizing()
                                ? useResolvedTheme().colors.accent
                                : useResolvedTheme().colors.lineSoft,
                            }}
                          />
                        </View>
                      </If>
                      <View style={{ flex: 1, flexDirection: 'column', minHeight: 0, minWidth: 0 }}>
                        {details}
                      </View>
                    </View>
                  }
                >
                  <View
                    style={{
                      position: 'absolute',
                      top: 0,
                      right: 0,
                      bottom: 0,
                      left: 0,
                      flexDirection: 'row',
                      minHeight: 0,
                    }}
                  >
                    <View
                      accessibilityLabel={tr('Return to docked view (Esc)')}
                      onPress={() => trajectorySurfaceMode.set('docked')}
                      style={{
                        flex: 1,
                        minWidth: 48,
                        height: '100%',
                        backgroundColor: 'rgba(0, 0, 0, 0.14)',
                      }}
                    />
                    <View
                      style={{
                        width:
                          trajectoryContainerLayout().kind === 'expanded'
                            ? (trajectoryContainerLayout() as { kind: 'expanded'; width: number })
                                .width
                            : '100%',
                        height: '100%',
                        flexShrink: 0,
                        flexDirection: 'column',
                        minHeight: 0,
                        backgroundColor: useResolvedTheme().surfaces.panel.background,
                        borderLeftWidth: useResolvedTheme().geometry.lineWidth,
                        borderLeftColor: useResolvedTheme().colors.lineSoft,
                      }}
                    >
                      {details}
                    </View>
                  </View>
                </If>
              );
            }}
          </Each>
          <If when={inspectorShown() && !inspectorSideBySide()}>
            <View
              accessibilityElementsHidden
              onPress={() => setInspectorOpen(false)}
              style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}
            />
          </If>
          <If when={platform.idiom !== 'terminal'}>
            <View
              ref={(node) => {
                inspectorSlot = node;
              }}
              disabled={!inspectorShown()}
              accessibilityElementsHidden={!inspectorShown()}
              style={
                inspectorSideBySide()
                  ? [
                      {
                        position: 'relative',
                        width: inspectorDocked() ? inspectorWidth : 0,
                        flexShrink: 0,
                        minHeight: 0,
                        overflow: 'hidden',
                      },
                      { pointerEvents: inspectorDocked() ? 'box-none' : 'none' },
                    ]
                  : [
                      { position: 'absolute', top: 0, bottom: 0, right: 0 },
                      { pointerEvents: inspectorShown() ? 'box-none' : 'none' },
                    ]
              }
            >
              <Presence
                when={inspectorShown()}
                onClose={() => {
                  inspectorMounted.set(false);
                  if (!untracked(inspectorOpen)) clearInspectorAssetIndex();
                }}
                class={inspectorMotion().class}
                startingClass={inspectorMotion().startingClass}
                endingClass={inspectorMotion().endingClass}
                style={
                  inspectorSideBySide()
                    ? [
                        {
                          position: 'absolute',
                          top: 0,
                          bottom: 0,
                          left: 0,
                          width: inspectorWidth,
                          minHeight: 0,
                        },
                        { pointerEvents: inspectorShown() ? 'box-none' : 'none' },
                      ]
                    : [
                        { flex: 1, minHeight: 0 },
                        { pointerEvents: inspectorShown() ? 'box-none' : 'none' },
                      ]
                }
              >
                {renderInspector(false)}
              </Presence>
            </View>
          </If>
        </View>
        <Each of={familyAction() ? [familyAction()!] : []} key={(target) => target}>
          {(item) => {
            const target = item();
            return (
              <SessionActions
                session={target.session}
                action={target.action}
                current={() => alive && familyAction() === target && props.visible()}
                close={() => {
                  if (familyAction() === target) familyAction.set(null);
                }}
                notice={(msg) =>
                  toast.show({
                    id: 'workbench.session-action-error',
                    tone: 'danger',
                    message: renderText(msg),
                  })
                }
                change={async (action) => {
                  await props.changeSession!(action);
                }}
                openSession={openFamilySession}
                openBeside={
                  canOpenFamilyBeside(target.session)
                    ? () => props.openBeside?.(target.session.id)
                    : undefined
                }
              />
            );
          }}
        </Each>
        <If when={props.visible() && bodyGallery.viewing() !== null}>
          <ImageViewer
            images={bodyGallery.images}
            start={bodyGallery.viewing()!.id}
            close={bodyGallery.close}
          />
        </If>
      </View>
    </BodyImageGalleryProvider>
  );
}
const historyEdgeFadeHeight = 14;

/** Softens where the history list is cut off by the header or the composer. */
function HistoryEdgeFade(props: { inset: () => number; bottom?: boolean }) {
  return (
    <Canvas
      accessibilityElementsHidden
      style={{
        position: 'absolute',
        left: props.inset(),
        right: props.inset(),
        top: props.bottom ? undefined : 0,
        bottom: props.bottom ? 0 : undefined,
        height: historyEdgeFadeHeight,
        pointerEvents: 'none',
      }}
      draw={(cx, size) => {
        const panel = useResolvedTheme().surfaces.panel.background;
        const fade = cx.createLinearGradient(0, 0, 0, size.height);
        const clear = `${panel}00`;
        const mid = `${panel}73`;
        fade.addColorStop(0, props.bottom ? clear : panel);
        fade.addColorStop(props.bottom ? 0.55 : 0.45, mid);
        fade.addColorStop(1, props.bottom ? panel : clear);
        cx.fillStyle = fade;
        cx.fillRect(0, 0, size.width, size.height);
      }}
    />
  );
}

function metricText(value: any): string {
  if (!value) return '';
  const parts: string[] = [];
  if (value.outputTokensPerSecond != null)
    parts.push(tr('{speed} tok/s', { speed: formatDecimal(value.outputTokensPerSecond, 1, 1) }));
  if (value.contextTokens != null) {
    const context = `${value.approximate || value.contextLastKnown ? '≈' : ''}${formatCompactCount(value.contextTokens)}`;
    const total =
      value.contextWindow != null ? ` / ${formatCompactCount(value.contextWindow)}` : '';
    const percent =
      value.contextWindow > 0
        ? ` · ${Math.round((value.contextTokens / value.contextWindow) * 100)}%`
        : '';
    parts.push(`${tr('Context')} ${context}${total}${percent}`);
  }
  return parts.join(' · ');
}
