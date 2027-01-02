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

import {
  announce,
  batch,
  cleanup,
  computed,
  createAnimatedValue,
  effect,
  fontScale,
  keyboardFrame,
  keymap,
  lifecycle,
  List,
  nativeComponent,
  network,
  platform,
  reduceMotion,
  safeAreaInsets,
  screenReaderEnabled,
  setAccessibilityFocus,
  Scroll,
  signal,
  Text,
  View,
  token,
  windowSize,
  type Accessor,
  type GestureResponderEvent,
  type InputRef,
  type JSX,
  type ListRef,
  type TextStyle,
  type ViewRef,
  untracked,
} from 'nsh';
import { iosAttachments } from 'maka/host';
import {
  AlertDialog,
  Input,
  MenuButton,
  NavPage,
  Presence,
  TextView,
  type MenuButtonItem,
} from 'nsh/base';
import { InputAccessoryView } from 'nsh/mobile';
import { trimHostWhitespace } from '../../hostText';
import { codeBlockOpen, Markdown } from '../../CodeBlockModal';
import { citationRowKind, groupCitationItems, mountedCitations } from './inlineCitations';
import { pendingRequests } from '../../approvalDeck';
import {
  attachmentRange,
  hostQuery,
  hasAgentEndpoint,
  watchHost,
  type AgentHistoryChunk,
  type AgentObservation,
  type AgentRoomMessage,
  type AgentSession,
} from '../../bridge';
import { approvalFeedback, ApprovalOutcome } from '../../ui/ApprovalCard';
import {
  historyPatch,
  type Projection,
  visibleHistory,
  compareOrders,
  localKey,
  type Order,
  type CachedMessage,
} from '../../state/offlineHistory';
import {
  offlineHost,
  saveHistory,
  localHosts,
  localPage,
  localChat,
  offlineFailure,
  retryIndex,
} from '../../state/offline';

import { TranscriptSkeleton } from '../../ui/Skeleton';
import { ThinkingMark, ShimmerText } from '../../ui/ThinkingMark';
import { BakaChoiceCard } from '../../ui/BakaChoiceCard';
import { ApprovalDeck, type ApprovalReceipt, type PendingCardAnchor } from '../../ui/ApprovalDeck';
import {
  formatQuietRunSummary,
  formatQuietTurnLabel,
  substantiveActivityParts,
} from '../../../../workbench/app/bakaQuietRuns';
import { formatDuration } from '../../../../workbench/app/duration';
import { formatMessageTime } from '../../../../workbench/app/messageTimeCore';
import {
  thinkingLevel as backendThinking,
  withThinkingLevel,
} from '../../../../workbench/app/modelSelectionCore';
import { CHAT_STREAM_PRESET, THINKING_STREAM_PRESET } from '../../../../workbench/app/streamPacing';
import { currentLocale, formatCount, isThinkingLevel, thinkingLevelLabel, tr } from '../../locale';
import {
  appendDraftQuotes,
  appendCommentedQuote,
  appendSideLink,
  assembleHistoryRows,
  isCompleteHistoryRow,
  backendKey,
  clearDraftQuotes,
  coalesceHistoryRows,
  compareHistoryRows,
  conversationKey,
  draftQuote,
  createConversationController,
  historyAddressKey,
  historyQuote,
  quoteLimit,
  removeDraftLink,
  removeDraftQuote,
  type DraftQuote,
  type RunTarget,
  type SideAnchor,
  type HistoryRow,
  type HistoryFence,
  type SendDelivery,
} from '../../state/chat';
import { choiceMenuItems, modelOption } from '../../state/modelMenu';
import { resolveModelSelection } from '../../state/modelSelection';
import {
  activeHostInfo,
  connectSavedHost,
  hostById,
  hostConnectionProgress,
  hostStatusKind,
  hostStatusText,
  isHostConnected,
  isPairingModalOpen,
  manualHostConnection,
  openChatLink,
  savedHosts,
  showToast,
} from '../../state/hostPool';
import { normalizeNoteUriTarget } from '../../state/notes';
import { workbenchAvatar } from '../../../../workbench/app/bakaAvatarState';
import {
  connectionAnnouncements,
  bakaReconnectPrimary,
  connecting,
  disconnected,
  type Feedback,
} from './bakaFeedback';
import { BakaTitle, chatsButton, pendingButton } from './BakaHome';
import { hapticSelection } from '../../state/preferences';
import { roomPlacement, roomVisitDestination } from '../../state/roomVisit';
import { createTextCopy } from '../../copyText';
import {
  changeHostBakaWorkItem,
  hostBakaAvatar,
  hostBakaWorkError,
  hostBakaWorkItemForSession,
  hostBakaWorkItems,
  isKnownHostBakaSession,
  markHostBakaRead,
  markSessionRead,
  bakaChoices,
  restartHostBaka,
  scopedBakas,
  watchSideQuestions,
  type ScopedSession,
} from '../../state/sessions';
import {
  canAdoptSession,
  groupBakaWorkItems,
  insertWorkMemberReferenceDraft,
  showManualBadge,
  sortWorkMembers,
  workMemberMenuId,
  workMemberStatusKey,
} from '../../state/bakaWorkItems';
import { createSideDraft, watchSideQuotes, type SideDraftRequest } from '../../state/sideQuestions';
import { increaseContrast, largePhoneText, motion, spacing, type } from '../../theme/tokens';
import {
  Button,
  ActionButton,
  BannerNotice,
  glassContentPressStyle,
  glassSurfaceStyle,
  useLiquidGlass,
  Icon,
  ScreenHeader,
  StatusDot,
} from '../../ui';
import { DisclosureSymbol } from '../../ui/FeedbackSymbol';

import { attachmentReports, liveReplyTurnId, replyAttachment } from '../../state/replyAttachment';
import { conversationImage, createAttachmentPreview } from '../../state/attachmentPreview';
import { exportWorkspaceFile } from '../../state/attachmentTransfer';
import {
  createAttachmentComposer,
  isPreviewableImage,
  type DraftAttachment,
} from '../../state/attachments';
import { resolveChatSubtitleLine, showChatFilesEntry } from './chatWorkspaceChrome';
import { ReplyImagePreview } from './ReplyImagePreview';
import { AttachmentPreviewModal } from './AttachmentPreviewModal';
import {
  AttachmentStrip,
  HistoryAttachments,
  type OnAttachmentPreview,
  UploadedAttachments,
  attachmentPickerItems,
  attachmentStripReserve,
} from './AttachmentStrip';
import { DropHighlight, DropSheet } from './ChatDrop';
import {
  formatInlineMention,
  isHumanRoomMember,
  roomMemberId,
  roomSeatId,
  roomMentionAt,
  formatGuestAgentName,
  resolveGuestAgentOwner,
} from '../../../../workbench/app/roomMessage';
import type { AutomationScope } from '../AutomationsScreen';
import { roomReply, type RoomReply } from '../../state/roomDraft';
import type { RoomMember } from '../../state/sessions';
import { RoomInfoSheet } from './RoomInfoSheet';
import {
  IosRoomSpaceStage,
  RoomSpaceReturnBanner,
  RoomSpacesSheet,
  useRoomSpaceLayout,
} from './RoomSpaceStage';
import {
  memberName,
  PinnedBanner,
  RoomMentions,
  RoomReplyBar,
  RoomTranscriptItem,
} from './RoomMessage';
import { TurnTocSheet } from './TurnTocSheet';
import { summarizeComposerUsage } from '../../../../workbench/app/composerUsageSummary';
import {
  activityIncludesBodyRow,
  groupHistoryTurns,
  groupBakaActivity,
  createOpeningPages,
  workerReceipt,
  detailsKey,
  detailsVisible,
  messageDetails,
  type DisplayTurn,
  type RoomTranscriptRow,
} from '../../state/historyTurns';
import { chatUsage } from './chatUsage';
import { ChatDetails, contextRatio, usagePillWidth, UsageButton } from './ChatDetails';
import { UserMessageBody } from './UserMessageBody';
import { PredictionRow } from './PredictionRow';
import { ComputerPreview } from './ComputerPreview';
import { ThinkingSlider } from './ThinkingSlider';
import { navigationTriggers } from '../../../../../../plugins/agent/conversations/navigationTriggers';
import {
  validSelection,
  type Selection,
} from '../../../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import { matchComposerCommand } from '../../../../workbench/app/composerCommands';
import { canUsePinnedPrompts, type TemplateSource } from '../../state/chatObservation';
import { templateInsertion } from '../../state/promptTemplates';
import { PromptTemplateSheet } from './PromptTemplateSheet';
import {
  draftCompletion,
  editMentionText,
  insertMentionText,
  sessionMentions,
} from '../../state/sessionMentions';
import { createSuggestions, SuggestionList } from './ComposerSuggestions';
import {
  quoteTurnIndex,
  quoteReturnKey,
  passageSources,
  exceedsQuoteLimit,
  foldedReplySegment,
  lastAnchoredRow,
  replyAnchor,
  replyQuoteRows,
  rowAnchor,
  sentQuoteSource,
  sideDraftAnchor,
  type SideDraftSource,
  type SentQuote,
} from './quoteSelection';
import { createSpecSessions } from '../../spec/SpecView';
import { dedupePromptHistory } from '../../../../workbench/app/promptHistory';
import {
  DraftQuoteStrip,
  draftQuoteHeight,
  HistoryQuotes,
  QuoteReturnButton,
  QuoteSelectionArea,
  type Passage,
  type PassageFocus,
  MessageBody,
  ReplyMarkdown,
  replyExtensions,
  createReplyActions,
  ReplyActions,
  type ReplyOutline,
} from './ChatQuotes';
import { ChatSheet, ConversationSheet } from './ChatSheet';
import { QuoteNoteEditor } from './QuoteNoteEditor';
import { findDraftQuote, updateQuoteNote } from '../../state/draftQuotes';
import { goalStatus } from '../../state/goal';
import { ChatContext, contextPageHeight, type ContextPin } from './ChatContext';
import { ChatSearchBar, matchLabel } from './ChatSearchBar';
import { chatSearchKeyScope, transcriptInsets, type SearchHit } from '../../state/chatSearch';
import {
  bakaBefore,
  bakaRows,
  insertWorkerReply,
  missingWorkerSequence,
  pendingWorkerReply,
  prependBakaPage,
  retainedBakaPage,
  visibleBakaRead,
  watchBakaTail,
  type BakaOutbox,
  type BakaPublication,
  type BakaWindow,
} from './bakaTranscript';
import { chatDrag } from './chatDrag';
import { dragScope, dragReference } from './dragReference';
import { SwipeReply } from './SwipeReply';
import {
  createReadingDrag,
  firstVisibleReplyKey,
  outlineBodyKey,
  outlineTurnIndex,
} from './readingDrag';
import { GoalContinuation, GoalSheet } from './GoalSheet';
import { createDictation, DictationStatus } from './Dictation';
import {
  ComposerPendingDock,
  pendingDockLimits,
  PendingSheet,
  type QueueEdit,
} from './ComposerPendingDock';
import { sendMotionKey, sendTransition } from './sendMotion';
import { canMoveToGroup, MoveToGroupSheet } from './MoveToGroupSheet';

import { BakaPrompts } from './BakaPrompts';
import {
  BakaTaskButton,
  BakaWorkSheet,
  bakaWorkActionMenuItems,
  performBakaWorkAction,
} from './BakaWorkSheet';
import { NewChatSheet } from './NewChatSheet';
import { ChatFamily, type FamilyTarget } from './ChatFamily';
import { SideQuestionList } from './ChatSideQuestions';
import { createMessageSelection, unchanged, type SelectionTurn } from './messageSelection';
import { finishOnPrepend, scrollingSelectionStroke, scrollViewport } from './selectionStroke';
import { MessageCheckbox, MessageSelectionBar } from './MessageSelectionBar';
import { canShowReplyActions, canShowSenderMenu } from './replyActions';
import { isFinalBody, replyShare, type ReplyShare } from './replyShare';
import { moveToConversations, togglePinSession, watchRelatedSessions } from '../../state/sessions';
import {
  bakaHistorySteps,
  currentWorkStatus,
  bakaLiveSteps,
  actionLabel,
  currentThinkingSummary,
  currentRunningAction,
  isPriorityWorkStatus,
  liveActivitySegment,
  liveHistoryTurn,
  liveStartedAt,
} from './bakaActivity';

type ActivityEntry =
  | { kind: 'thinking'; key: string; text: string }
  | { kind: 'tool'; key: string; label?: string; isError: boolean }
  | ActivityBody;

type ActivityBody = { kind: 'body'; key: string; row: HistoryRow; projected: boolean };
type ActivitySummary = { thoughts: number; tools: number };

function messageAlignment(row: DisplayTurn | RoomTranscriptRow) {
  const mine = row.kind === 'room' ? row.message.author.kind === 'human' : row.role === 'user';
  return mine ? 'right' : 'left';
}

function messageCaption(row: DisplayTurn | RoomTranscriptRow, body?: HistoryRow) {
  const locale = currentLocale();
  const time = (at?: number | null) =>
    at == null ? '' : formatMessageTime(at, Date.now(), { locale });
  if (row.kind === 'room') return time(row.message.at);
  if (row.role === 'user') return time(row.first.timestamp);

  const { timestamp, name, elapsed, usage, rate } = messageDetails(row, body);
  const summary = [
    time(timestamp),
    name,
    elapsed != null && elapsed >= 0 ? formatDuration(elapsed, 'milliseconds') : '',
  ];
  const counts = [
    usage?.input_tokens == null
      ? ''
      : tr('{count} input tokens', { count: formatCount(usage.input_tokens) }),
    usage?.output_tokens == null
      ? ''
      : tr('{count} output tokens', { count: formatCount(usage.output_tokens) }),
    rate == null
      ? ''
      : tr('Cache hit {rate}', {
          rate: new Intl.NumberFormat(locale, {
            style: 'percent',
            maximumFractionDigits: 1,
          }).format(rate),
        }),
  ];
  return [summary, counts]
    .map((parts) => parts.filter(Boolean).join(' · '))
    .filter(Boolean)
    .join('\n');
}

const ChatRotors = nativeComponent<{ labels: string[] }, { jump: { row: string; depth: number } }>(
  'MakaChatRotors',
  { props: ['labels'], events: ['jump'] },
);

function TurnFailure(props: { text: string }) {
  const expanded = signal(false);
  const copy = createTextCopy();
  const error = computed(() => {
    const http = /^model HTTP request failed \(status (\d{3})\)(?:: )?/.exec(props.text);
    const reason = props.text.slice(http?.[0].length ?? 0).trim();
    const summary = reason.split('\n', 1)[0];
    return { status: http?.[1], summary, canExpand: summary.length > 80 || summary !== props.text };
  });
  return (
    <View
      testID="chat-error"
      style={{
        backgroundColor: token('destructive-tint'),
        borderRadius: 12,
        paddingHorizontal: 12,
        paddingBottom: 10,
      }}
    >
      <View class="flex-row items-center gap-2">
        <Icon name="warning" size={16} color={token('destructive')} />
        <Text style={{ ...type.subheadlineMedium, flex: 1, color: token('foreground') }}>
          {error().status === '429' ? tr('Rate limited') : tr('Turn failed')}
          {error().status ? ' · HTTP ' + error().status : ''}
        </Text>
        <If when={error().canExpand}>
          <Button
            class="active:opacity-60"
            style={{ minHeight: 44, justifyContent: 'center' }}
            onPress={() => expanded.update((value) => !value)}
          >
            <Text style={{ ...type.footnote, color: token('primary') }}>
              {expanded() ? tr('Show less') : tr('Show more')}
            </Text>
          </Button>
        </If>
        <Button
          accessibilityLabel={tr('Copy')}
          style={{ minHeight: 44, minWidth: 44, alignItems: 'center', justifyContent: 'center' }}
          onPress={() => void copy(props.text, tr('Copied'))}
        >
          <Icon name="copy" size={16} color={token('primary')} />
        </Button>
      </View>
      <If when={expanded() || error().summary}>
        <Text
          style={{
            ...type.subheadline,
            color: token('foreground'),
            numberOfLines: !expanded() && error().canExpand ? 3 : undefined,
            textOverflow: 'ellipsis',
          }}
        >
          {expanded() ? props.text : error().summary}
        </Text>
      </If>
    </View>
  );
}

function isToolCall({ first }: HistoryRow) {
  return Boolean(first.tool?.call) && first.role !== 'tool_result';
}

function splitActivityBodies(turn: DisplayTurn, detail: readonly HistoryRow[] = []) {
  let lastWork = turn.groups.at(-1);
  for (const rows of [turn.activity, detail]) {
    const last = rows.findLast(
      (row) => isToolCall(row) || (row.first.field === 'thinking' && row.text.trim()),
    )?.first;
    if (last && (!lastWork || compareHistoryRows(last, lastWork) > 0)) lastWork = last;
  }
  const middle: HistoryRow[] = [];
  const tail: HistoryRow[] = [];
  for (const body of turn.bodies) {
    const { first } = body;
    if (
      lastWork &&
      first.role === 'assistant' &&
      !first.finalOutput &&
      !first.finalAnswer &&
      compareHistoryRows(first, lastWork) < 0
    ) {
      middle.push(body);
    } else {
      tail.push(body);
    }
  }
  return { middle, tail };
}

const historyField = ({ first }: HistoryRow) =>
  first.field + ':' + historyAddressKey(first.position);

function orderedActivity(
  turn: DisplayTurn,
  detail: readonly HistoryRow[] | undefined,
  middle: readonly HistoryRow[],
  tail: readonly HistoryRow[],
  bakaChat: boolean,
): ActivityEntry[] {
  // A folded reply anchors the read, not the work. Merge the source byte ranges
  // in history order before reducing tool updates to their original seat.
  const middleFields = new Set(middle.map(historyField));
  const tailFields = new Set(tail.map(historyField));
  const timeline = coalesceHistoryRows([...turn.activity, ...middle, ...(detail ?? [])]);
  const entries = new Map<string, ActivityEntry>();
  for (const row of timeline) {
    const { field, tool } = row.first;
    if (tool) {
      const key = 'tool:' + (tool.toolUseId || row.key);
      const previous = entries.get(key);
      entries.set(key, {
        kind: 'tool',
        key,
        label:
          tool.call?.title?.translations?.[currentLocale()] ??
          tool.call?.title?.fallback ??
          tool.call?.name ??
          (previous?.kind === 'tool' ? previous.label : undefined),
        isError: Boolean(tool.result?.isError || (previous?.kind === 'tool' && previous.isError)),
      });
    } else if (field === 'thinking') {
      const key = 'thinking:' + row.key;
      if (row.text.trim()) entries.set(key, { kind: 'thinking', key, text: row.text });
    } else if (row.text && activityIncludesBodyRow(row, bakaChat)) {
      const source = historyField(row);
      if (tailFields.has(source)) continue;
      const key = 'body:' + row.key;
      entries.set(key, { kind: 'body', key, row, projected: middleFields.has(source) });
    }
  }
  return [...entries.values()];
}

function summarizeActivity(activity: readonly ActivityEntry[]): ActivitySummary {
  let thoughts = 0;
  const tools = new Set<string>();
  for (const entry of activity) {
    if (entry.kind === 'thinking') thoughts++;
    else if (entry.kind === 'tool') tools.add(entry.key);
  }
  return { thoughts, tools: tools.size };
}

function historyActivitySummary(turn: DisplayTurn): ActivitySummary | undefined {
  const work = turn.folded?.foldedWork;
  const hasHiddenWork = Boolean(work || turn.groups.length);
  const tools = new Set<string>();
  let thoughts = 0;
  for (const row of turn.activity) {
    if (row.first.tool) {
      // Host summaries count calls, not returns. A result can carry paired call
      // metadata from a hidden group, but it is not a second call.
      if (!hasHiddenWork || isToolCall(row)) tools.add(row.first.tool.toolUseId || row.key);
    } else if (row.text.trim()) {
      thoughts++;
    }
  }
  const counts = { thoughts, tools: tools.size };
  if (work) return { thoughts: thoughts + work.thoughts, tools: tools.size + work.tools };
  for (const { work } of turn.groups) {
    counts.thoughts += work!.thoughts;
    counts.tools += work!.tools;
  }
  if (counts.thoughts || counts.tools || hasHiddenWork) return counts;
}

type ActivityRead = {
  generation: number;
  fingerprint: string;
  kind: 'loading' | 'failed' | 'ready';
  value?: HistoryRow[];
};

function CitationGroups<T extends { key: string }>(props: {
  items: readonly T[];
  classify: (item: T) => 'source' | 'hidden' | 'other';
  render: (item: Accessor<T>) => JSX.Element;
}) {
  const groups = computed(() => groupCitationItems(props.items, props.classify));
  return (
    <Each of={groups()} key={(group) => group.key}>
      {(group) => (
        <If when={group().source} else={props.render(() => group().items[0]!)}>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', columnGap: 6, rowGap: 0 }}>
            <Each of={group().items} key={(item) => item.key}>
              {(item) => props.render(item)}
            </Each>
          </View>
        </If>
      )}
    </Each>
  );
}

function standaloneActivity(turn: DisplayTurn) {
  return turn.role === 'assistant' && !turn.baka && !turn.bodies.length && !turn.failures?.length;
}

function wakeTitle(count: number) {
  return tr('Background work') + ' · ' + tr('turn.updates_count', { count });
}

function wakeDuration(ms: number | null) {
  return ms !== null && ms >= 1000 ? formatDuration(ms).replaceAll(' ', '\u00a0') : '';
}

function WakeSummary(props: {
  row: { child: boolean; title: string; stats: string; duration: string };
}) {
  const inlineStats = () => props.row.child && windowSize().width >= 360 * fontScale();
  const muted = (): TextStyle => ({
    ...type.footnote,
    color: token('muted-foreground'),
    fontVariant: ['tabular-nums'],
  });
  return (
    <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
      <View style={{ flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', columnGap: 8 }}>
        <Text
          style={{
            ...muted(),
            ...(!props.row.child ? { ...type.subheadlineMedium, color: token('foreground') } : {}),
            flexGrow: 1,
            flexBasis: 100 * fontScale(),
            maxWidth: '100%',
          }}
        >
          {props.row.title + (inlineStats() && props.row.stats ? ' · ' + props.row.stats : '')}
        </Text>
        <If when={props.row.duration}>
          <Text style={{ ...muted(), numberOfLines: 1, flexShrink: 0, marginLeft: 'auto' }}>
            {props.row.duration}
          </Text>
        </If>
      </View>
      <If when={!inlineStats() && props.row.stats}>
        <Text style={muted()}>{props.row.stats}</Text>
      </If>
    </View>
  );
}

function CollapsibleActivity(props: {
  activity: readonly ActivityEntry[];
  live?: {
    compact: boolean;
    detail: string;
    waiting: boolean;
    runningTools: number;
    workStatus: ReturnType<typeof currentWorkStatus> | 'Stopping reply…';
    lightweight?: boolean;
    startedAt?: number;
    active?: boolean;
    action?: string;
    actionIcon?: 'terminal' | 'puzzle';
    extraActivity?: readonly ActivityEntry[];
  };
  history?: {
    summary?: ActivitySummary;
    bakaTurn?: DisplayTurn;
    expanded: boolean;
    detail?: ActivityRead;
    onToggle: () => void;
    onRetry: () => void;
  };
  expanded?: boolean;
  onToggle?: () => void;
  renderBody?: (entry: Accessor<ActivityBody>) => JSX.Element;
  classifyBody?: (row: HistoryRow) => 'source' | 'hidden' | 'other';
}) {
  const clock = signal<number | undefined>(undefined);
  const ticking = computed(() => props.live?.active && props.live.startedAt != null);
  effect(() => {
    if (!ticking()) return;
    clock.set(Date.now());
    const timer = setInterval(() => clock.set(Date.now()), 1000);
    cleanup(() => clearInterval(timer));
  });
  const canExpand = () => !!props.history || props.activity.length > (props.live?.compact ? 1 : 0);
  const expanded = () => props.history?.expanded ?? (canExpand() && !!props.expanded);
  const toggle = () => {
    hapticSelection();
    if (props.history) props.history.onToggle();
    else props.onToggle?.();
  };
  const summary = computed(() =>
    props.history ? props.history.summary : summarizeActivity(props.activity),
  );

  const visible = () => {
    const turn = props.history?.bakaTurn;
    if (!turn) return !!props.live || !!summary();
    if (turn.quiet || turn.wake) return true;
    return !!(
      summary()?.tools ||
      turn.folded?.foldedWork?.messages ||
      turn.groups.some((group) => group.work?.messages)
    );
  };
  const steps = computed<readonly ActivityEntry[]>(() => {
    const turn = props.history?.bakaTurn;
    if (!turn) {
      if (!props.live?.extraActivity) return props.activity;
      const entries = new Map(props.activity.map((entry) => [entry.key, entry]));
      for (const entry of props.live.extraActivity) {
        if (!entries.has(entry.key)) entries.set(entry.key, entry);
      }
      return [...entries.values()];
    }
    if (!expanded()) return [];
    return bakaHistorySteps(
      coalesceHistoryRows([...turn.activity, ...(props.history?.detail?.value ?? [])]),
      tr,
    );
  });
  const prose = computed(() =>
    props.history?.bakaTurn && expanded()
      ? props.activity.filter(
          (entry): entry is ActivityBody =>
            entry.kind === 'body' && entry.row.first.role === 'assistant',
        )
      : [],
  );
  const activityLabels = {
    toolsCount: (count: number) => tr('turn.tools_count', { count }),
    messagesCount: (count: number) => tr('turn.agent_messages_count', { count }),
    thoughtsCount: (count: number) => tr('turn.thoughts_count', { count }),
    formatDuration,
  };
  const summaryText = () => {
    const turn = props.history?.bakaTurn;
    if (turn?.quiet || turn?.wake) {
      if (turn.quiet)
        return formatQuietRunSummary(turn.quiet, {
          ...activityLabels,
          backgroundWork: tr('Background work'),
          updatesCount: (count) => tr('turn.updates_count', { count }),
        });
      const { index, metric } = turn.wake!;
      return formatQuietTurnLabel(
        { ...metric, index, replied: false, expanded: expanded() },
        {
          ...activityLabels,
          stepIndex: (index) => tr('turn.quiet_step_index', { index }),
          replied: '',
          working: tr('Working…'),
        },
      );
    }
    if (props.live) {
      const status = props.live.workStatus;
      if (props.live.lightweight && !isPriorityWorkStatus(status)) return tr('Working…');
      return tr(status);
    }
    if (turn) return platform.os === 'ios' ? tr('Processing steps') : tr('Activity');
    const counts = summary();
    if (!counts?.tools) return platform.os === 'ios' ? tr('Activity') : tr('Thought process');
    return platform.os !== 'ios' && counts.thoughts
      ? tr('Thought process · {count, plural, one {# tool} other {# tools}}', {
          count: counts.tools,
        })
      : tr('Used {count, plural, one {# tool} other {# tools}}', { count: counts.tools });
  };

  const wakeRow = computed(() => {
    const turn = props.history?.bakaTurn;
    if (platform.os !== 'ios' || props.live || !turn) return;
    const { quiet, wake } = turn;
    if (wake) {
      const { running, counts, elapsedMs } = wake.metric;
      return {
        child: true,
        title: tr('turn.quiet_step_index', { index: wake.index + 1 }),
        stats: running
          ? tr('Working…')
          : substantiveActivityParts(counts, activityLabels).join(' · '),
        duration: wakeDuration(elapsedMs),
      };
    }
    if (quiet && expanded()) {
      return {
        child: false,
        title: wakeTitle(quiet.updates),
        stats: substantiveActivityParts(quiet, activityLabels).join(' · '),
        duration: wakeDuration(quiet.totalMs),
      };
    }
  });
  const lightweight = () =>
    platform.os === 'ios' &&
    (props.live ? !props.history?.bakaTurn && props.live.lightweight : !!props.history);
  const elapsedText = () => {
    const start = props.live?.startedAt;
    const now = clock();
    const elapsed = start != null && now != null ? now - start : 0;
    return props.live?.lightweight && elapsed >= 1000 ? formatDuration(elapsed) : '';
  };
  const label = () => (elapsedText() ? `${summaryText()} · ${elapsedText()}` : summaryText());

  const collapsedBaka = () => platform.os === 'ios' && props.history?.bakaTurn && !expanded();
  const displaySummary = () => {
    const quiet = props.history?.bakaTurn?.quiet;
    if (!quiet || !collapsedBaka()) return summaryText();
    const duration = wakeDuration(quiet.totalMs);
    return wakeTitle(quiet.updates) + (duration ? ' · ' + duration : '');
  };
  const activityInset = () => {
    const turn = props.history?.bakaTurn;
    if (collapsedBaka()) return 0;
    if (turn?.quiet && expanded()) return 0;
    if (turn?.wake && !turn.wake.last && !expanded()) return 0;
    return 8;
  };
  return (
    <If when={visible()}>
      <View
        style={{
          marginBottom: activityInset(),
          ...(wakeRow()?.child
            ? {
                marginLeft: 4,
                borderLeftWidth: 1,
                borderLeftColor: token('separator'),
                paddingLeft: 11,
              }
            : {}),
        }}
      >
        <View
          role={canExpand() ? 'button' : undefined}
          accessibilityLabel={label()}
          accessibilityState={canExpand() ? { expanded: expanded() } : undefined}
          onPress={canExpand() ? toggle : undefined}
          class={canExpand() ? 'active:opacity-70' : ''}
          style={{
            alignSelf: wakeRow() ? 'stretch' : 'flex-start',
            maxWidth: props.history?.bakaTurn ? '100%' : undefined,
            minHeight: canExpand() ? spacing.rowMinHeight : 32,
            marginBottom:
              lightweight() && !expanded() && (props.live?.action || props.live?.detail)
                ? canExpand()
                  ? -8
                  : -2
                : 0,
            paddingHorizontal: lightweight() ? 0 : 10,
            paddingVertical: !props.live && collapsedBaka() ? 2 : 5,
            borderRadius: 8,
            borderCurve: 'continuous',
            backgroundColor: lightweight() ? 'transparent' : token('inline-card'),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <If
            when={props.live}
            else={
              <If
                when={wakeRow()}
                else={
                  <Text
                    style={{
                      ...type.footnote,
                      color: token('muted-foreground'),
                      ...(props.history?.bakaTurn ? { flexShrink: 1, minWidth: 0 } : {}),
                      ...(collapsedBaka()
                        ? { numberOfLines: 2, textOverflow: 'ellipsis' as const }
                        : {}),
                    }}
                  >
                    {displaySummary()}
                  </Text>
                }
              >
                {(row) => <WakeSummary row={row()} />}
              </If>
            }
          >
            <ThinkingMark
              size={20}
              surface={lightweight() ? 'canvas' : 'inline-card'}
              state={() =>
                props.live?.waiting
                  ? 'waiting'
                  : (props.live?.runningTools ?? 0) > 0
                    ? 'working'
                    : 'thinking'
              }
            />
            <If
              when={!props.live?.waiting}
              else={
                <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                  {summaryText()}
                </Text>
              }
            >
              <ShimmerText
                text={summaryText()}
                style={type.footnote}
                surface={lightweight() ? 'canvas' : 'inline-card'}
              />
            </If>
            <If when={elapsedText()}>
              <Text
                style={{
                  ...type.footnote,
                  color: token('muted-foreground'),
                  fontVariant: ['tabular-nums'],
                }}
              >
                · {elapsedText()}
              </Text>
            </If>
          </If>
          <If when={canExpand()}>
            <DisclosureSymbol expanded={expanded()} />
          </If>
        </View>

        <If when={!expanded() && props.live?.lightweight && props.live.action}>
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 26 }}>
            <Icon
              name={props.live?.actionIcon ?? 'puzzle'}
              size={14}
              color={token('muted-foreground')}
            />
            <Text style={{ ...type.footnote, color: token('muted-foreground'), flex: 1 }}>
              {props.live?.action}
            </Text>
          </View>
        </If>
        <If when={!expanded() && props.live?.detail}>
          <Text
            style={{
              ...type.footnote,
              color: token('muted-foreground'),
              numberOfLines:
                props.live?.lightweight && platform.idiom === 'pad' && windowSize().width >= 600
                  ? 3
                  : 2,
              textOverflow: 'ellipsis',
              marginTop: 4,
              paddingLeft: props.live?.lightweight ? 26 : 0,
            }}
          >
            {props.live?.detail}
          </Text>
        </If>
        <If
          when={
            expanded() &&
            !props.history?.bakaTurn?.quiet &&
            (!props.history?.bakaTurn ||
              steps().length > 0 ||
              props.history.detail?.kind !== 'ready')
          }
        >
          <View
            style={{
              marginTop: 6,
              paddingLeft: 12,
              borderLeftWidth: 2,
              borderLeftColor: token('separator'),
              gap: 6,
            }}
          >
            <If when={props.history?.detail?.kind === 'loading' && !props.history.detail.value}>
              <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                {tr('Loading…')}
              </Text>
            </If>
            <If when={props.history?.detail?.kind === 'failed'}>
              <ActionButton
                title={tr('Retry')}
                variant="quiet"
                compact
                onPress={() => props.history?.onRetry()}
              />
            </If>
            <CitationGroups
              items={steps()}
              classify={(entry) =>
                entry.kind === 'body' ? (props.classifyBody?.(entry.row) ?? 'other') : 'other'
              }
              render={(entry) => {
                const thought = () => {
                  const item = entry();
                  return item.kind === 'thinking' ? item : undefined;
                };
                const tool = () => {
                  const item = entry();
                  return item.kind === 'tool' ? item : undefined;
                };
                const body = () => {
                  const item = entry();
                  return item.kind === 'body' ? item : undefined;
                };
                return (
                  <>
                    <If when={thought()}>
                      {(thought) => (
                        <TextView
                          markdown={thought().text}
                          options={{
                            streaming: Boolean(props.live),
                            preserveLineBreaks: true,
                          }}
                          streamReveal={
                            props.live ? { ...THINKING_STREAM_PRESET, active: true } : undefined
                          }
                          styles={{
                            root: {
                              ...type.footnote,
                              color: token('muted-foreground'),
                              lineHeight: 19,
                            },
                            paragraph: {
                              ...type.footnote,
                              color: token('muted-foreground'),
                              lineHeight: 19,
                            },
                          }}
                        />
                      )}
                    </If>
                    <If when={tool()}>
                      {(tool) => (
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <If when={tool().isError}>
                            <StatusDot kind="error" size={6} />
                          </If>
                          <Text
                            style={{
                              ...type.footnote,
                              color: tool().isError
                                ? token('destructive')
                                : token('muted-foreground'),
                              flex: 1,
                              minWidth: 0,
                              numberOfLines: 2,
                              textOverflow: 'ellipsis',
                            }}
                          >
                            {tool().label ?? tr('Tool call')}
                          </Text>
                        </View>
                      )}
                    </If>
                    <If when={body()}>{(entry) => props.renderBody?.(entry)}</If>
                  </>
                );
              }}
            />
          </View>
        </If>
        <CitationGroups
          items={prose()}
          classify={(entry) => props.classifyBody?.(entry.row) ?? 'other'}
          render={(entry) => props.renderBody?.(entry)}
        />
      </View>
    </If>
  );
}

function UserBubble(props: {
  children?: JSX.Element;
  onHeight?: (height: number) => void;
  motionKey?: string;
}) {
  return (
    <View
      onLayout={({ bounds }) => props.onHeight?.(bounds.size.height)}
      style={{
        width: '84%',
        alignSelf: 'flex-end',
        flexDirection: 'row',
        justifyContent: 'flex-end',
      }}
    >
      <View
        sharedBounds={props.motionKey}
        sharedTransition={sendTransition}
        style={{
          flexShrink: 1,
          paddingHorizontal: 14,
          paddingVertical: 10,
          borderRadius: 18,
          borderCurve: 'continuous',
          backgroundColor: token('user-bubble-tint'),
          gap: 4,
        }}
      >
        {props.children}
      </View>
    </View>
  );
}

let nextChatPage = 0;

export function ChatScreen(
  props: {
    item: ScopedSession;
    backToChat?: boolean;
    bakaHome?: {
      feedback: Accessor<Feedback>;
      settings: () => void;
      switchComputer: (rootId: string) => void;
      pending: () => void;
    };
    zoomSource?: string;
    active: Accessor<boolean>;
    covered?: boolean;
    onBack: () => void;
    onOpenNote: (noteId: string) => void;
    onOpenAutomations?: (scope: AutomationScope) => void;
  } & (
    | {
        mainChat?: ScopedSession;
        onNewChat: () => void;
        onShowChats: () => void;
        onStepChat: (step: -1 | 1) => void;
        onBakaRestarted: (item: ScopedSession) => void;
        onHomeRoom: (session: AgentSession) => void;
        onFamily: (target: FamilyTarget, zoomSource?: string) => void;
        onOpenProjectFiles: (item: ScopedSession, fileDragScope: () => string | undefined) => void;
        onAskSideQuestion: (request: SideDraftRequest) => void;
        onOpenSideQuestion: (
          main: ScopedSession,
          session: AgentSession,
          zoomSource?: string,
        ) => void;
        pendingSide?: never;
      }
    | {
        pendingSide: {
          request: SideDraftRequest;
          onConnectionChanged: () => void;
          onForked: (
            session: AgentSession,
            question: string,
            quotes: readonly DraftQuote[],
            observed: AgentObservation,
          ) => void;
        };
        mainChat?: never;
        onBakaRestarted?: never;
        onHomeRoom?: never;
        onFamily?: never;
        onOpenProjectFiles?: never;
        onAskSideQuestion?: never;
        onOpenSideQuestion?: never;
      }
  ),
) {
  const rootId = props.item.rootId;
  const sessionId = props.item.session.id;
  const specSessions = createSpecSessions();
  const pageKey = 'chat-' + ++nextChatPage;
  const familySource = pageKey + ':family';
  const sidesSource = pageKey + ':sides';
  const replySource = (row: HistoryRow) => pageKey + ':reply:' + row.key;
  const sideSource = (key: string) => pageKey + ':side:' + key;
  const pending = props.pendingSide;
  const sideDraft =
    pending &&
    createSideDraft(pending.request, props.active, pending.onConnectionChanged, pending.onForked);
  const ctrl = createConversationController(
    rootId,
    props.item.session,
    props.active,
    !pending,
    props.item.localId,
  );
  const feedback = approvalFeedback<ApprovalReceipt>();
  const inlineInteractions = computed(() =>
    pendingRequests(ctrl.pendingInteractions(), feedback.outcomes()),
  );
  const choiceFeedback = approvalFeedback<{ title: string; accepted: boolean }>();
  const choices = computed(() => (pending ? [] : bakaChoices(rootId, sessionId)));
  const hasInteractions = () =>
    choices().length > 0 ||
    choiceFeedback.outcome() !== null ||
    inlineInteractions().length > 0 ||
    feedback.outcome() !== null ||
    ctrl.interactionError() !== null;

  const goalOpen = signal(false);
  const workSheetOpen = signal(false);
  const newDirectTaskOpen = signal(false);
  effect(() => {
    if (!props.active()) {
      goalOpen.set(false);
      workSheetOpen.set(false);
      newDirectTaskOpen.set(false);
    }
  });
  // Capture the durable tail once per excursion. Preview deltas are not messages.
  const awaySince = signal<number | null>(null);
  const queueExpanded = signal(false);
  const composerSheet = signal<'quotes' | 'pending' | 'attachments' | null>(null);
  const quoteNote = signal<
    { kind: 'new'; quote: Omit<DraftQuote, 'id'> } | { kind: 'edit'; quote: DraftQuote } | null
  >(null);
  const queueEditor = signal<QueueEdit | null>(null);
  const pendingSheet = computed(() => composerSheet() === 'pending' || !!queueEditor());
  const followLatest = signal(!ctrl.isRoom());
  const showMessageDetails = signal(false);
  const detailOverride = signal<string | null>(null);
  const showsDetails = (key: string) => detailsVisible(showMessageDetails(), detailOverride(), key);
  const detailsAction = (key: string) => ({
    label: showsDetails(key)
      ? tr('Hide details for this message')
      : tr('Show details for this message'),
    onSelect: () => detailOverride.update((current) => (current === key ? null : key)),
  });
  const searching = signal(false);
  const searchHeight = signal(0);
  const searchHit = signal<SearchHit | null>(null);
  const closeSearch = () => {
    if (searching() && awaySince() === null && !ctrl.roomWindow()) followLatest.set(true);
    searching.set(false);
    searchHeight.set(0);
  };
  const transcriptRef = signal<ListRef | undefined>(undefined);
  let pagingDrag: number | undefined;
  const reading = createReadingDrag();
  let inputRef: InputRef | undefined;
  let openedTranscript = false;

  const session = () => ctrl.observation()?.session ?? props.item.session;
  const homeTitle = () => (pending ? undefined : session().homeRoomTitle);
  const side = () => !!session().branch?.side;
  const hostOnline = () => isHostConnected(rootId);
  const hostName = () => hostById(rootId)?.hostName ?? props.item.hostName;
  const isBaka = computed(
    () =>
      ctrl.isBaka() ||
      scopedBakas().some(
        (entry) => entry.host.rootId === rootId && entry.outbox?.sessionId === sessionId,
      ),
  );
  const supportsFamily = () =>
    !pending && !ctrl.isRoom() && !isBaka() && activeHostInfo(rootId) != null;
  const familyEnabled = computed(() => supportsFamily() && props.active());
  const childrenCatalog = watchRelatedSessions(
    rootId,
    sessionId,
    supportsFamily,
    'children',
    props.active,
  );
  const familyAvailable = computed(
    () =>
      familyEnabled() &&
      Boolean(
        session().parentSessionId || childrenCatalog.sessions()?.length || childrenCatalog.error(),
      ),
  );
  const familyOpen = signal(false);
  const resolvedTitle = () => {
    const title = session().title;
    return isBaka() && !title ? 'Baka' : title;
  };
  const backTitle = () => {
    if (pending) return tr('Side Question');
    const title = resolvedTitle();
    if (!side()) return title;
    return title ? tr('Side Question · {title}', { title }) : tr('Side Question');
  };
  const sessionTitle = () => {
    if (pending) {
      const source = pending.request.source;
      if (sideDraft?.busy()) return tr('Side Question · {title}', { title: tr('Creating…') });
      return source.kind === 'row' && source.preview
        ? tr('Side Question · {title}', { title: source.preview })
        : tr('Side Question');
    }
    if (props.bakaHome)
      return savedHosts().length > 1 ? tr('{name} Baka', { name: hostName() }) : 'Baka';
    return side() && showContext() ? resolvedTitle() : backTitle();
  };
  const bakaWork = computed(() => {
    if (!isBaka()) return [];
    const snapshot = hostBakaWorkItems(rootId);
    return snapshot?.sessionId === sessionId ? snapshot.items : [];
  });
  // UIKit rebuilds the title on disconnect. Keep this portrait with its chat instead.
  const portrait = signal<ReturnType<typeof hostBakaAvatar>>();
  if (props.bakaHome) {
    const { feedback } = props.bakaHome;
    effect(() => {
      const avatar = hostBakaAvatar(rootId);
      if (avatar || disconnected(feedback())) portrait.set(avatar);
    });
  }
  const avatarState = computed(() =>
    workbenchAvatar(bakaWork(), session(), false, choices().length),
  );
  const workGroups = computed(() => groupBakaWorkItems(bakaWork()));
  const workMatch = computed(() =>
    !pending && !isBaka() && !ctrl.isRoom()
      ? hostBakaWorkItemForSession(rootId, sessionId)
      : undefined,
  );
  const workMembers = computed(() => {
    const match = workMatch();
    return match && match.item.members.length > 1 ? sortWorkMembers(match.item.members) : [];
  });
  const workActionBusy = signal(false);
  const manualWorkMode = () => {
    const match = workMatch();
    return !!match && showManualBadge(match.item, match.availability.hasActiveMember);
  };
  const workMenu = computed(() => {
    const match = workMatch();
    if (!match || session().archived) return { items: [], lookup: new Map() };
    return bakaWorkActionMenuItems(
      match.item,
      activeHostInfo(match.managerRootId)?.generation,
      { rootId, sessionId },
      workActionBusy(),
      undefined,
      match.availability,
    );
  });
  const canAdoptChat = computed(
    () =>
      !pending &&
      !ctrl.isRoom() &&
      canAdoptSession({
        session: session(),
        isBaka:
          isBaka() ||
          isKnownHostBakaSession(rootId, sessionId) ||
          (!side() && !ctrl.nonBakaSession()),
        hasBaka: hostBakaWorkItems(rootId)?.sessionId != null,
        managed: !!workMatch(),
        online: hostOnline(),
      }),
  );
  const adoptActionId = () => `work-adopt:${session().revision}:${generation()}`;
  const workMemberItems = computed(() =>
    workMembers().map((member) => {
      const statusKey = workMemberStatusKey(member);
      const sameHost = member.rootId === rootId;
      const host = sameHost ? undefined : hostById(member.rootId);
      const conn = sameHost ? activeHostInfo(rootId) : activeHostInfo(member.rootId);
      const online = sameHost
        ? hostOnline() && hasAgentEndpoint(conn)
        : !!host && hasAgentEndpoint(conn);
      const hostTag = sameHost
        ? undefined
        : host
          ? !conn
            ? host.hostName + ' · ' + tr('Offline')
            : hasAgentEndpoint(conn)
              ? host.hostName
              : host.hostName + ' · ' + tr('Unavailable')
          : tr('Unavailable');
      return {
        id: workMemberMenuId(member.rootId, member.sessionId),
        rootId: member.rootId,
        sessionId: member.sessionId,
        disabled: !online,
        label: [member.title, hostTag, statusKey ? tr(statusKey) : undefined]
          .filter(Boolean)
          .join(' · '),
        checked: sameHost && member.sessionId === sessionId,
      };
    }),
  );
  const workMemberBadge = () => {
    const members = workMembers();
    if (members.length < 2) return '';
    const idx = members.findIndex(
      (member) => member.rootId === rootId && member.sessionId === sessionId,
    );
    return formatCount((idx >= 0 ? idx : 0) + 1) + '/' + formatCount(members.length);
  };
  const switchWorkMember = (
    target: { rootId: string; sessionId: string; disabled?: boolean } | undefined,
  ) => {
    if (!target || target.disabled || (target.rootId === rootId && target.sessionId === sessionId))
      return;
    if (
      target.rootId !== rootId &&
      (!hostById(target.rootId) || !hasAgentEndpoint(activeHostInfo(target.rootId)))
    ) {
      showToast(tr('Unavailable'));
      return;
    }
    props.onFamily?.({
      kind: 'member',
      rootId: target.rootId,
      id: target.sessionId,
      replace: true,
    });
  };
  const assistantName = () => (isBaka() ? 'Baka' : 'Maka');
  // A disconnect invalidates the live Baka head, not the home route.
  const bakaChrome = () => !!props.bakaHome || isBaka();
  const subtitleLine = () =>
    resolveChatSubtitleLine({
      forking: ctrl.forking(),
      pendingMainTitle: pending?.request.main.session.title,
      mainChatTitle: props.mainChat?.session.title,
      side: side(),
      isBaka: bakaChrome(),
      manualLabel: manualWorkMode() ? tr('Manual') : undefined,
      hostName: hostName(),
      workspacePath: session().workspace?.path,
      multiHost: !props.bakaHome && savedHosts().length > 1,
      labels: {
        creatingFork: tr('Creating fork…'),
        sideQuestion: tr('Side Question'),
        sideQuestionWithTitle: (title) => tr('Side Question · {title}', { title }),
        defaultWorkspace: tr('Default workspace'),
      },
    });
  const accessoryId = 'maka-chat-accessory:' + conversationKey(rootId, sessionId);
  const generation = computed(() => activeHostInfo(rootId)?.generation);
  const bakaPage = signal<{ generation: number; outbox: BakaWindow }>();
  const baka = computed(() => retainedBakaPage(bakaPage(), sessionId));
  const bakaConnection = computed(() =>
    props.active() && lifecycle() === 'active' && network().online && isBaka()
      ? generation()
      : undefined,
  );
  effect(() => {
    const connection = bakaConnection();
    if (connection == null) return;
    cleanup(
      watchHost<BakaOutbox>(
        rootId,
        connection,
        crypto.randomUUID(),
        'watchBakaOutbox',
        { sessionId, tail: true },
        (tail) => {
          const outbox = watchBakaTail(baka()?.outbox, tail, ctrl.chunks());
          bakaPage.set({ generation: connection, outbox });
        },
        (cause) => console.warn('Could not watch Baka messages', cause),
      ),
    );
  });
  const missingWorker = computed(() => {
    const page = baka();
    if (page && page.generation === bakaConnection()) return missingWorkerSequence(page.outbox);
  });
  effect(() => {
    const sequence = missingWorker();
    const connection = bakaConnection();
    if (sequence == null || connection == null) return;
    let current = true;
    cleanup(() => {
      current = false;
    });
    void untracked(() =>
      hostQuery<BakaOutbox>(
        'agent',
        'bakaOutbox',
        { sessionId, after: sequence - 1, limit: 1 },
        rootId,
        connection,
      ),
    )
      .then((single) => {
        const page = baka();
        const answer = single.messages[0];
        if (
          !current ||
          page?.generation !== connection ||
          single.sessionId !== sessionId ||
          !answer
        )
          return;
        const outbox = insertWorkerReply(page.outbox, answer);
        if (outbox !== page.outbox) bakaPage.set({ generation: connection, outbox });
      })
      .catch((cause) => {
        if (current) console.warn('Could not load unread worker reply', cause);
      });
  });
  const bakaCursor = computed(() => {
    const page = baka();
    if (
      page &&
      page.generation === bakaConnection() &&
      ctrl.historyFence()?.generation === page.generation
    )
      return bakaBefore(page.outbox, ctrl.chunks());
  });
  const bakaFailure = signal<{ generation: number; before: number }>();
  const bakaEarlierFailed = () => {
    const failed = bakaFailure();
    return failed && failed.generation === bakaConnection() && failed.before === bakaCursor();
  };
  let bakaLoad: Promise<void> | undefined;
  const loadingEarlier = () =>
    ctrl.loadingEarlier() || (bakaCursor() != null && !bakaEarlierFailed());
  effect(() => {
    const before = bakaCursor();
    const connection = bakaConnection();
    if (before == null || connection == null || bakaEarlierFailed()) return;
    let current = true;
    cleanup(() => {
      current = false;
      bakaLoad = undefined;
    });
    bakaLoad = untracked(() =>
      hostQuery<BakaOutbox>('agent', 'bakaOutbox', { sessionId, before }, rootId, connection),
    )
      .then((older) => {
        if (!current) return;
        const page = baka();
        if (!page || page.generation !== connection) return;
        if (older.sessionId !== sessionId) {
          bakaPage.set(undefined);
          return;
        }
        const outbox = prependBakaPage(page.outbox, before, older);
        bakaPage.set({ generation: connection, outbox });
      })
      .catch((cause) => {
        if (!current) return;
        bakaFailure.set({ generation: connection, before });
        console.warn('Could not load earlier Baka messages', cause);
      });
  });
  const historyRows = computed(() => assembleHistoryRows(ctrl.chunks()));
  const replies = computed(() => {
    const page = baka();
    return page && bakaRows(page.generation, page.outbox.messages);
  });
  const expandedTurns = signal<ReadonlySet<string>>(new Set());
  const historyTurns = computed(() =>
    groupHistoryTurns(historyRows(), replies(), { bakaChat: isBaka() }),
  );
  const ownerAtOpen = props.item.localId ?? offlineHost(hostById(rootId))?.id;
  const localId = computed(() => {
    if (pending || session().incognito || session().kind !== 'agent') return;
    const current = hostById(rootId);
    if (!ownerAtOpen) {
      const id = offlineHost(current)?.id;
      return id && ctrl.ownsPartition(id) ? id : undefined;
    }
    const host = localHosts().find((h) => h.id === ownerAtOpen);
    if (
      host &&
      ctrl.ownsPartition(host.id) &&
      (!current || (!current.ephemeral && current.peerId === host.owner.peer))
    )
      return host.id;
  });
  const localRows = signal<CachedMessage[]>([]);
  const moreLocal = signal(false);
  const retryLocal = signal(0);
  let failedPage: { before?: Order } | undefined;
  const localFailed = () => {
    const failure = offlineFailure();
    return failure === 'index' || (failure?.id === localId() && failure?.sessionId === sessionId);
  };
  const retryStorage = () => {
    if (offlineFailure() === 'index') return void retryIndex();
    const id = localId();
    if (!id) return;
    offlineFailure.set(undefined);
    ctrl.retryText();
    if (failedPage) void earlierLocal(failedPage.before);
    retryLocal.update((n) => n + 1);
  };
  let readingLocal = false;
  let disposed = false;
  cleanup(() => {
    disposed = true;
  });
  async function earlierLocal(before?: Order) {
    const id = localId();
    if (!id || readingLocal) return;
    readingLocal = true;
    try {
      const result = await localPage({ id, sessionId }, before);
      if (disposed || !result || id !== localId()) return;
      if (before && localRows()[0]?.order !== before) return;
      localRows.update((old) => (before ? [...result.rows, ...old] : result.rows));
      failedPage = undefined;
      moreLocal.set(result.more);
    } catch {
      if (!disposed && id === localId()) {
        failedPage = { before };
        offlineFailure.set({ id, sessionId, operation: 'page' });
      }
    } finally {
      readingLocal = false;
    }
  }
  effect(() => {
    const id = localId();
    if (!id) {
      localRows.set([]);
      moreLocal.set(false);
      return;
    }
    untracked(() => {
      if (localChat({ id, sessionId })) void earlierLocal();
    });
  });
  const localTitle = () =>
    ctrl.observation()?.session.title ??
    (props.item.localId ? undefined : props.item.session.title);
  const localBaka = computed(() => {
    const id = localId();
    return !!props.bakaHome || isBaka() || !!(id && localChat({ id, sessionId })?.baka);
  });
  effect(() => {
    const id = localId();
    if (id) ctrl.bindDraft({ id, sessionId, title: localTitle(), baka: localBaka() });
  });
  let previousProjection: Projection | undefined;
  let projectionRevision = 0;
  effect(() => {
    const id = localId();
    retryLocal();
    const fence = ctrl.historyFence();
    if (
      !id ||
      !props.active() ||
      !fence ||
      generation() !== fence.generation ||
      !ctrl.historyLoaded()
    )
      return;
    const home = localBaka();
    if (home && (baka()?.generation !== fence.generation || bakaCursor() != null)) return;
    const rows = historyTurns();
    const first = ctrl.chunks()[0];
    const complete = !ctrl.hasMoreBefore();
    if (!complete && !first) return;
    const next: Projection = {
      rows: visibleHistory(rows),
      title: localTitle(),
      baka: home,
      start: first && first.offset === 0 ? [first.order.path, first.order.itemIndex, 0] : undefined,
      complete,
    };
    const revision = ++projectionRevision;
    void saveHistory(
      { id, sessionId },
      () => {
        if (
          revision !== projectionRevision ||
          generation() !== fence.generation ||
          localId() !== id
        )
          return;
        return historyPatch(previousProjection, next);
      },
      () => {
        if (!disposed && localId() === id && generation() === fence.generation) {
          previousProjection = next;
          const head = next.start ?? next.rows[0]?.order;
          localRows.update((old) =>
            complete
              ? next.rows
              : head
                ? [...old.filter((row) => compareOrders(row.order, head) < 0), ...next.rows]
                : old,
          );
        }
      },
    );
  });
  let previousQuietKeys = new Set<string>();
  const turns = computed(() => {
    if (!isBaka()) return historyTurns();
    const rows = groupBakaActivity(historyTurns(), expandedTurns(), previousQuietKeys);
    previousQuietKeys = new Set(rows.filter((row) => row.quiet).map((row) => row.key));
    return rows;
  });
  const hasMoreBefore = ctrl.hasMoreBefore;
  const transcript = computed<readonly (DisplayTurn | RoomTranscriptRow)[]>(() =>
    ctrl.isRoom()
      ? ctrl.roomMessages().map((message) => ({ kind: 'room' as const, key: message.id, message }))
      : turns(),
  );
  const displayRows = computed(() => {
    const rows = transcript();
    if (!localRows().length || ctrl.isRoom()) return rows;
    const first = ctrl.chunks()[0]?.order;
    const cold = !ctrl.historyLoaded() || (localBaka() && !baka() && !turns().some((t) => t.baka));
    const cached = cold
      ? localRows()
      : ctrl.hasMoreBefore() && first
        ? localRows().filter((m) => compareOrders(m.order, [first.path, first.itemIndex, 0]) < 0)
        : [];
    const prefix = cached.map((message) => ({
      kind: 'local' as const,
      key: localKey(message.order),
      message,
    }));
    return cold ? prefix : [...prefix, ...rows];
  });
  const isRunning = () => ctrl.runTarget() !== null;
  const announceConnection = connectionAnnouncements(announce);
  effect(() => {
    if (!props.active() || lifecycle() !== 'active') return;
    const online = hostOnline();
    const notify =
      hostConnectionProgress(rootId) === 'reconnecting' ||
      (props.bakaHome && disconnected(props.bakaHome.feedback())) ||
      manualHostConnection(rootId)?.status === 'error';
    announceConnection(
      online,
      online ? tr('Connected') : notify ? hostStatusText(rootId) : undefined,
    );
  });
  const canReconnect = () => !hostOnline() && !!hostById(rootId) && !hostConnectionProgress(rootId);
  const draft = ctrl.draft;
  const mainDraft = () => !sideDraft && !ctrl.isRoom();
  const quotes = computed(() => (sideDraft ? sideDraft.quotes() : draft().quotes));
  const links = computed(() => (sideDraft ? [] : draft().links));
  const composerSource = () => (sideDraft ? sideDraft.text() : draft().input.text);
  const display = computed(() => sessionMentions(composerSource()));
  const composerText = () => display().text;
  const editComposer = (text: string) =>
    sideDraft ? sideDraft.text.set(text) : ctrl.editText(text);
  let insertion: ReturnType<typeof insertMentionText>;
  const insertComposer = (range: Selection, text: string) => {
    if (!inputRef) return;
    const current = display();
    insertion = insertMentionText(current, range, text, editComposer);
    if (!insertion) {
      inputRef.setSelection(range.end, range.end);
      return current.text;
    }
    inputRef.setSelection(range.start, range.end);
    inputRef.insertText(insertion.insert);
    return insertion.value;
  };
  const referenceTask = (task: { id: string; title: string; rootId: string }) => {
    if (
      !props.active() ||
      !isBaka() ||
      !hostOnline() ||
      session().archived ||
      !inputRef ||
      composing() ||
      dictation.active() ||
      ctrl.sending() ||
      selection.active()
    )
      return;
    const source = composerSource();
    const rootName = task.rootId !== rootId ? hostById(task.rootId)?.hostName : undefined;
    const { next, inserted } = insertWorkMemberReferenceDraft(
      source,
      { ...task, rootName },
      rootId,
    );
    const end = composerText().length;
    inputRef.focus();
    if (inserted) insertComposer({ start: end, end }, next.slice(source.length));
  };
  const quoteLimitReached = () => quotes().length >= quoteLimit;
  const canComment = () => props.active() && mainDraft() && !ctrl.sending();
  const canQuote = () => canComment() && !quoteLimitReached();
  const composing = signal(false);
  const hasContent = () => ctrl.hasDraftEdits() || composing();
  effect(() => {
    generation();
    feedback.clear();
    choiceFeedback.clear();
  });
  const moving = signal<number | null>(null);
  const canMove = () => !pending && canMoveToGroup(ctrl.nonBakaSession());
  effect(() => {
    const target = moving();
    if (target !== null && (!props.active() || target !== generation() || !canMove()))
      moving.set(null);
  });
  const dictationOwner = computed(() =>
    props.active() && !sideDraft && !ctrl.isRoom() && !ctrl.sending()
      ? conversationKey(rootId, sessionId)
      : undefined,
  );
  const dictation = createDictation(
    rootId,
    dictationOwner,
    generation,
    (text) => {
      inputRef?.commitComposition();
      inputRef?.command('appendParagraph', text);
    },
    showToast,
  );
  const hasChatSettings = () =>
    !sideDraft && !ctrl.isRoom() && activeHostInfo(rootId)?.endpoints.includes('settings');
  const pickerBlocked = () => composing() || !hasChatSettings() || dictation.active();
  const picker = signal<{ source: string; range: Selection; generation: number } | null>(null);
  const attachmentPreview = createAttachmentPreview(rootId, sessionId, props.active, generation);
  const attachments = sideDraft
    ? undefined
    : createAttachmentComposer(
        rootId,
        sessionId,
        props.active,
        generation,
        dictation.active,
        () => attachmentPreview.state()?.request.draftKey,
      );
  const composerAvailable = () =>
    props.active() &&
    !pendingSheet() &&
    !newDirectTaskOpen() &&
    !selection.active() &&
    picker() === null &&
    !attachments?.picking() &&
    !drop?.review();

  const scanTextAvailable = signal(false);
  effect(() => {
    if (!props.active() || lifecycle() !== 'active') {
      scanTextAvailable.set(false);
      return;
    }
    let current = true;
    cleanup(() => {
      current = false;
    });
    void iosAttachments.scanTextAvailable().then(
      (available) => {
        if (current) scanTextAvailable.set(available);
      },
      (cause) => console.warn('Could not check text scanning availability', cause),
    );
  });
  const canScanText = () => scanTextAvailable() && !composing() && !sideDraft?.busy();

  const members = computed(
    () => new Map(ctrl.roomState()?.members.map((member) => [roomMemberId(member), member])),
  );
  const transcriptMembers = computed(() => {
    const combined = new Map(
      ctrl.roomParticipants().map((member) => [roomMemberId(member), member]),
    );
    for (const [id, member] of members()) combined.set(id, member);
    // An earlier check of a plan goes by the name and the picture of the plan's place in the Room.
    const seats = new Map([...members().values()].map((member) => [roomSeatId(member), member]));
    for (const [id, member] of combined) {
      const seat = member.plan && seats.get(roomSeatId(member));
      if (seat) combined.set(id, { ...member, title: seat.title, avatarId: seat.avatarId });
    }
    return combined;
  });
  const roomPins = computed(
    () => ctrl.roomState()?.pinned.filter((message) => message.deletedAt == null) ?? [],
  );
  const pinIds = computed(() => new Set(roomPins().map((pin) => pin.id)));
  const byId = computed(() => {
    const messages = new Map<string, AgentRoomMessage>();
    for (const message of roomPins()) messages.set(message.id, message);
    for (const message of ctrl.roomMessages()) messages.set(message.id, message);
    return messages;
  });
  const replyFor = (id?: string | null): RoomReply | undefined => {
    if (!id) return;
    const target = byId().get(id);
    if (!target) return { id, sender: null, preview: tr('Original message') };
    if (target.deletedAt != null) return { id, sender: null, preview: tr('Message deleted') };
    return roomReply(target);
  };
  const replyName = (reply?: RoomReply) => {
    const author = reply && byId().get(reply.id)?.author;
    if (author?.kind === 'guest_human') return author.displayName;
    if (author?.kind === 'guest_agent') {
      const owner = resolveGuestAgentOwner(
        author.membershipId,
        { ownerName: author.ownerName },
        transcriptMembers(),
      );
      return formatGuestAgentName(author.displayName, owner, tr('Guest agent'));
    }
    if (!reply || (!reply.sender && byId().get(reply.id)?.author.kind !== 'human'))
      return tr('Reply');
    const member = reply.sender && transcriptMembers().get(reply.sender);
    return member
      ? memberName(member, transcriptMembers(), { includeGuestFallback: true })
      : reply.sender
        ? tr('Agent')
        : tr('You');
  };
  const roomDisabled = () => !hostOnline() || ctrl.roomBusy() || session().archived;
  const startReply = (message: AgentRoomMessage) => {
    closeSearch();
    ctrl.replyTo(message);
    inputRef?.focus();
  };
  effect(() => {
    const target = picker();
    if (target && (!props.active() || target.generation !== generation())) picker.set(null);
  });
  const openPicker = () => {
    const connection = generation();
    if (!composerAvailable() || connection === undefined || pickerBlocked()) return;
    const source = composerText();
    const end = source.length;
    const caret = suggestions.selection();
    const range = validSelection(source, caret) ? caret : { start: end, end };
    picker.set({ source, range, generation: connection });
    inputRef?.blur();
  };
  const composerCommands = () => [
    ...(showChatFilesEntry({ isRoom: ctrl.isRoom(), isBaka: bakaChrome() }).composerCommand
      ? [{ trigger: navigationTriggers.files, title: tr('Files'), run: openFiles }]
      : []),
    {
      trigger: navigationTriggers.latest,
      title: tr('Latest'),
      run: () => scrollToBottom(!reduceMotion()),
    },
  ];
  const insertFromPicker = (content: string) => {
    const target = picker();
    if (
      !target ||
      target.generation !== generation() ||
      !props.active() ||
      pickerBlocked() ||
      !inputRef
    )
      return;
    const source = composerText();
    const end = source.length;
    const range = target.source === source ? target.range : { start: end, end };
    const edit = templateInsertion(source, range, content);
    picker.set(null);
    inputRef.focus();
    insertComposer(edit, edit.text);
  };
  const canSendTemplate = () => !pendingSheet() && !pickerBlocked() && ctrl.canSendTemplate();
  const sendTemplate = (text: string) => {
    const target = picker();
    if (!target || target.generation !== generation() || !canSendTemplate()) return;
    picker.set(null);
    deliverTemplate('picker', text);
  };
  const deliverTemplate = (source: TemplateSource, text: string) => {
    void ctrl.sendTemplate(source, text).then((sent) => {
      if (sent && props.active() && !selection.active()) scrollToBottom(false);
    });
  };
  const send = (
    delivery: SendDelivery = 'steer',
    target?: NonNullable<ReturnType<typeof ctrl.runTarget>>,
  ) => {
    if (
      !composerAvailable() ||
      !hostOnline() ||
      composing() ||
      dictation.active() ||
      (sideDraft ? !sideDraft.canSend() : !ctrl.canDeliver())
    )
      return;
    const command =
      delivery === 'steer' &&
      !sideDraft &&
      !ctrl.isRoom() &&
      matchComposerCommand(composerCommands(), composerText());
    if (command) {
      editComposer('');
      command.found.run();
      return;
    }
    if (sideDraft) void sideDraft.submit();
    else
      void ctrl.sendMessage(delivery, target).then((sent) => {
        if (sent && props.active() && !selection.active()) scrollToBottom(false);
      });
  };
  let unbindSend: (() => void) | undefined;
  const unbindComposerSend = () => {
    unbindSend?.();
    unbindSend = undefined;
  };
  cleanup(unbindComposerSend);
  const bindComposerSend = () => {
    unbindComposerSend();
    unbindSend = keymap.bind('mod+enter', () => send('steer', ctrl.runTarget() ?? undefined), {
      when: 'always',
    });
  };

  let pendingVisit = 0;
  const openPending = () => {
    pendingVisit++;
    inputRef?.commitComposition();
    inputRef?.blur();
    unbindComposerSend();
    composerSheet.set('pending');
  };
  const openQueue = () => {
    queueExpanded.set(true);
    openPending();
  };
  const editQueuedMessage = async (messageId: string) => {
    if (!props.active() || dictation.active() || ctrl.queueBusy() || queueEditor()) return;
    openQueue();
    const visit = pendingVisit;
    const base = await ctrl.readQueuedMessage(messageId);
    if (base && visit === pendingVisit && props.active() && composerSheet() === 'pending')
      queueEditor.set({ messageId, base, text: base.message });
  };
  const closePending = () => {
    batch(() => {
      if (queueEditor()) ctrl.clearQueueError();
      queueEditor.set(null);
      composerSheet.set(null);
    });
  };

  const runActions = () => {
    const target = ctrl.runTarget();
    if (sideDraft || !target || ctrl.runControlBusy() || pendingSheet()) return null;
    // Native menus can outlive the binding that opened them. Fence the item ID
    // itself, so selecting A's item can never resolve to B's handler.
    const id = JSON.stringify(target);
    return {
      target,
      queue: {
        id: 'queue:' + id,
        label: tr('Add to queue'),
        icon: 'text.append',
        disabled: !ctrl.canDeliver() || composing() || dictation.active(),
      },
      stop: {
        id: 'stop:' + id,
        label: tr('Stop current reply'),
        icon: 'stop.fill',
        destructive: true,
      },
    };
  };
  const selectRunAction = (id: string) => {
    const actions = runActions();
    if (!actions) return;
    if (id === actions.stop.id) void ctrl.stopRun(actions.target);
    if (id === actions.queue.id && !actions.queue.disabled) send('queue', actions.target);
  };

  effect(() => {
    if (!codeBlockOpen()) return;
    inputRef?.blur();
    composerSheet.set(null);
  });

  const openPreview = (request: Parameters<typeof attachmentPreview.open>[0]) => {
    if (codeBlockOpen()) return;
    closeSearch();
    inputRef?.blur();
    composerSheet.set(null);
    void attachmentPreview.open(request);
  };
  const onLink = (url: string) => {
    const noteId = normalizeNoteUriTarget(url);
    if (noteId) return props.onOpenNote(noteId);
    openChatLink(url, rootId, (path) =>
      openPreview({ location: { kind: 'remote', source: { kind: 'workspace', path } } }),
    );
  };
  const exporting = signal<{ name: string; progress: () => number } | null>(null);
  const cancelExport = () => exporting.set(null);
  effect(() => {
    if (!props.active() || generation() === undefined) cancelExport();
    cleanup(cancelExport);
  });
  const shareWorkspaceFile = async (path: string, expectedVersion?: string) => {
    const epoch = generation();
    if (epoch === undefined) return showToast(tr('Computer is offline'));
    if (!props.active()) return;
    if (exporting()) return showToast(tr('Wait for the current download to finish.'));
    const name = path.split('/').at(-1)!;
    const progress = signal(0);
    const job = { name, progress };
    exporting.set(job);
    const current = () => exporting() === job && props.active() && generation() === epoch;
    try {
      await exportWorkspaceFile({
        stage: (name) => iosAttachments.workspaceExport(name),
        read: (path, offset, version) =>
          attachmentRange(rootId, epoch, {
            sessionId,
            path,
            offset,
            expectedVersion: version,
            limit: 256 * 1024,
          }),
        path,
        expectedVersion,
        current,
        onProgress: (percent) => progress.set(percent),
      });
    } catch (cause) {
      console.warn('Could not share workspace file', cause);
      if (current()) showToast(tr('Could not share attachment'));
    } finally {
      if (exporting() === job) cancelExport();
    }
  };
  function* attachmentRows() {
    const fence = ctrl.historyFence();
    for (const row of transcript()) {
      if (row.kind === 'room') {
        const { message } = row;
        if (message.deletedAt == null && message.content.attachments.length) {
          yield {
            items: message.content.attachments,
            source: (attachmentIndex: number) => ({
              kind: 'room' as const,
              messageId: message.id,
              attachmentIndex,
            }),
          };
        }
      } else if (row.attachments && fence) {
        const { items, position } = row.attachments;
        yield {
          items,
          source: (attachmentIndex: number) => ({
            kind: 'history' as const,
            through: fence.through ?? 0,
            position,
            attachmentIndex,
          }),
        };
      }
    }
  }
  const openRemotePreview: OnAttachmentPreview = {
    open(info, source, zoomSource, items) {
      if (
        isPreviewableImage(info.mimeType) &&
        (source.kind === 'history' || source.kind === 'room')
      ) {
        const image = conversationImage(source, attachmentRows());
        if (image) openPreview({ ...image, zoomSource });
      } else {
        openPreview({
          info,
          zoomSource,
          messageItems: items,
          location: { kind: 'remote', source },
        });
      }
    },
    cachedUrl: attachmentPreview.cachedUrl,
    duration: attachmentPreview.duration,
  };
  const openDraftPreview = (item: DraftAttachment, zoomSource?: string) => {
    const draft = { info: item.info, draftKey: item.key, zoomSource };
    if (item.local?.staged) {
      void item.local.staged.present().catch((cause) => {
        console.warn('Could not preview staged attachment', cause);
        showToast(tr('Could not preview document'));
      });
    } else if (item.local) {
      openPreview({ ...draft, location: { kind: 'local', url: item.local.url } });
    } else if (item.kind === 'ready') {
      openPreview({
        ...draft,
        location: { kind: 'remote', source: { kind: 'uploaded', id: item.info.id } },
      });
    }
  };
  effect(() => {
    const image = attachmentPreview.state()?.request;
    if (image?.draftKey === undefined) return;
    const item = attachments?.items().find(({ key }) => key === image.draftKey);
    if (!item || (image.location.kind === 'local' && item.local?.url !== image.location.url)) {
      attachmentPreview.close();
    }
  });
  const canDraftImage = () =>
    composerAvailable() && !dictation.active() && !session().archived && !ctrl.sending();
  const markupAction = () => {
    const bound = generation();
    if (!attachments || !canDraftImage() || !attachments.canPick() || bound === undefined) return;
    return (file: File) => {
      if (!canDraftImage()) return false;
      const result = attachments.addDraftImage({
        rootId,
        sessionId,
        generation: bound,
        name: file.name,
        blob: file,
      });
      if (result !== true) return result;
      attachmentPreview.close();
      inputRef?.focus();
      return true;
    };
  };
  const imageDraftAction = (image = attachmentPreview.replyImage()) => {
    if (!attachments || !canDraftImage()) return;
    if (!image) return;
    return {
      issue: attachments.draftImageIssue(image),
      add() {
        if (attachments.addDraftImage(image) !== true) return;
        attachmentPreview.close();
        inputRef?.focus();
      },
    };
  };
  const removePreviewedDraft = () => {
    const key = attachmentPreview.state()?.request.draftKey;
    if (key === undefined) return;
    attachmentPreview.close();
    attachments?.remove(key);
  };
  const attachmentCount = () => attachments?.items().length ?? 0;
  const failedAttachments = computed(() => {
    const keys: number[] = [];
    for (const item of attachments?.items() ?? []) {
      if (item.kind === 'failed' || item.kind === 'encodeFailed' || item.kind === 'captureFailed')
        keys.push(item.key);
    }
    return keys;
  });
  const attachmentFailed = () => failedAttachments().length > 0;
  const attachmentLabel = () =>
    tr(attachmentFailed() ? 'Attachments ({count}) · Upload failed' : 'Attachments ({count})', {
      count: attachmentCount(),
    });
  let previousFailures = failedAttachments();
  effect(() => {
    const failed = failedAttachments();
    if (
      failed.some((key) => !previousFailures.includes(key)) &&
      props.active() &&
      lifecycle() === 'active'
    )
      announce(attachmentLabel());
    previousFailures = failed;
  });
  const canBranch = computed(
    () =>
      !sideDraft && generation() != null && session().kind === 'agent' && !ctrl.isRoom() && !side(),
  );
  const canFork = () => canBranch() && !!ctrl.nonBakaSession();
  const forkDisabled = () => ctrl.forking() || !!ctrl.selectingModel();
  const fork = (anchor: SideAnchor | null) => {
    if (!canFork() || forkDisabled() || !props.onFamily) return;
    inputRef?.blur();
    void ctrl.fork(
      anchor ? { kind: 'through_source_turn', position: anchor.position } : { kind: 'end' },
      (session) => props.onFamily?.({ kind: 'session', session }),
    );
  };
  const quoteOrigin = () => ({
    sessionId,
    sessionName: resolvedTitle() || assistantName(),
    capturedAt: Date.now(),
    truncated: false,
  });
  const messageQuote = (row: HistoryRow, text: string, combined?: readonly HistoryRow[]) => {
    const reference = historyQuote(row, text, assistantName());
    const anchor = combined
      ? combined.every(rowAnchor)
        ? replyAnchor(combined)
        : undefined
      : rowAnchor(row);
    if (platform.os === 'ios') reference.source = quoteOrigin();
    if (combined) reference.sourceMessageId = undefined;
    return { sourceKey: row.key, reference, anchor };
  };
  const appendQuote = (...args: Parameters<typeof messageQuote>) =>
    addQuote(messageQuote(...args), false);
  const commentMessage = (row: HistoryRow, text: string) => commentQuote(messageQuote(row, text));
  const commentQuote = (quote: Omit<DraftQuote, 'id'>) => {
    if (!canComment()) return;
    const existing = findDraftQuote(quotes(), quote);
    if (!existing && quoteLimitReached()) {
      showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
      return;
    }
    inputRef?.blur();
    quoteNote.set(existing ? { kind: 'edit', quote: existing } : { kind: 'new', quote });
  };
  const quoteMessage = (...args: Parameters<typeof messageQuote>) =>
    addQuote(messageQuote(...args));
  const addQuote = (quote: Omit<DraftQuote, 'id'>, feedback = true) => {
    if (ctrl.isRoom() || !appendDraftQuotes(rootId, sessionId, [quote])) return false;
    if (feedback) hapticSelection();
    return true;
  };
  const sideCatalog =
    pending?.request.catalog ?? watchSideQuestions(props.item, canBranch, props.active);
  const traySource = { kind: 'tray' } as const;
  const canAskFromTray = computed(() => canBranch() && !!sideDraftAnchor(traySource, quotes()));
  const askSide = (source: SideDraftSource, selected?: DraftQuote) => {
    const connection = generation();
    if (!props.active() || !canBranch() || connection == null || !props.onAskSideQuestion)
      return false;
    const current = source.kind === 'row' ? quotes().filter(({ anchor }) => anchor) : quotes();
    const next =
      selected &&
      !current.some(
        ({ sourceKey, reference }) =>
          sourceKey === selected.sourceKey && reference.text === selected.reference.text,
      )
        ? [...current, selected]
        : current;
    if (next.length > quoteLimit) {
      showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
      return false;
    }
    if (!sideDraftAnchor(source, next)) return false;
    inputRef?.blur();
    props.onAskSideQuestion({
      main: { ...props.item, session: session() },
      generation: connection,
      source,
      quotes: next,
      catalog: sideCatalog,
      pendingModel: () => ctrl.selectingModel()?.done,
    });
    return true;
  };
  const askAboutRow = (row: HistoryRow, selection?: string) => {
    const anchor = rowAnchor(row);
    return (
      !!anchor &&
      askSide(
        {
          kind: 'row',
          anchor,
          preview: (selection ?? row.text).match(/\S.{0,79}/su)?.[0].replace(/\s+/g, ' ') ?? '',
        },
        selection ? draftQuote(row.key, messageQuote(row, selection).reference, anchor) : undefined,
      )
    );
  };
  const forkReply = (rows: readonly HistoryRow[]) => {
    const anchor = replyAnchor(rows);
    return anchor ? { disabled: forkDisabled(), onPress: () => fork(anchor) } : undefined;
  };
  const askAboutReply = (rows: readonly HistoryRow[]) => {
    const row = canBranch() && lastAnchoredRow(rows);
    return row ? () => askAboutRow(row) : undefined;
  };

  const sideList = signal<{ kind: 'all' } | { kind: 'anchor'; key: string } | null>(null);
  const sideAtAnchor = computed(() => {
    const groups = new Map<string, AgentSession[]>();
    for (const session of sideCatalog.sessions() ?? []) {
      const anchor = session.branch?.position;
      if (anchor?.kind !== 'through_source_turn') continue;
      const key = historyAddressKey(anchor.position);
      const group = groups.get(key);
      if (group) group.push(session);
      else groups.set(key, [session]);
    }
    return groups;
  });
  const sideRows = () => {
    const list = sideList();
    return list?.kind === 'anchor' ? (sideAtAnchor().get(list.key) ?? []) : sideCatalog.sessions();
  };
  const openSide = (sideSession: AgentSession, zoomSource?: string) => {
    if (!props.active()) return;
    const list = sideList();
    sideList.set(null);
    inputRef?.blur();
    props.onOpenSideQuestion?.(
      { ...props.item, session: session() },
      sideSession,
      list?.kind === 'anchor' ? sideSource(list.key) : zoomSource,
    );
  };
  const activeSide = signal<string>();
  effect(() => {
    if (props.active()) activeSide.set(undefined);
  });
  const focusPassage = signal<PassageFocus>();
  const sideQuotes =
    platform.os === 'ios' && !pending
      ? watchSideQuotes(rootId, sideCatalog.sessions, () => canBranch() && props.active())
      : undefined;
  const resolvePassage = computed(() => passageSources(turns(), hasMoreBefore()));
  let checkingMain = false;
  const bringBack = async () => {
    const main = props.mainChat;
    if (!main || checkingMain) return;
    const connection = generation();
    if (connection == null) {
      showToast(tr('Computer is offline'));
      return;
    }
    const sessionId = main.session.id;
    const current = () => props.active() && generation() === connection;
    checkingMain = true;
    try {
      const { session: source } = await hostQuery<AgentObservation>(
        'agent',
        'observe',
        { sessionId },
        rootId,
      );
      if (!current()) return;
      if (source.id !== sessionId) throw new Error('Host observed a different conversation');
      appendSideLink(rootId, sessionId, session());
      props.onBack();
    } catch (cause) {
      if (!current()) return;
      console.warn('Could not read the main conversation', cause);
      showToast(tr('The main conversation is no longer available.'));
    } finally {
      checkingMain = false;
    }
  };
  const showAllSides = () => {
    inputRef?.blur();
    sideList.set({ kind: 'all' });
  };
  effect(() => {
    generation();
    sideList.set(null);
  });
  const hasLivePreview = () => {
    const p = ctrl.livePreview();
    return isRunning() || Boolean(p.body.trim() || p.activity.length);
  };
  const liveActivity = computed<ActivityEntry[]>(() => {
    const preview = ctrl.livePreview();
    if (preview.runId !== ctrl.runTarget()?.runId) return [];
    if (isBaka()) return bakaLiveSteps(preview, tr);
    const entries: ActivityEntry[] = preview.activity.map((entry) =>
      entry.kind === 'thinking'
        ? entry
        : {
            kind: 'tool',
            key: platform.os === 'ios' ? 'tool:' + entry.tool.toolUseId : entry.key,
            label: tr(actionLabel(entry.tool.name)),
            isError: false,
          },
    );
    return platform.os === 'ios'
      ? [...new Map(entries.map((entry) => [entry.key, entry])).values()]
      : entries;
  });
  const workStatus = computed(() => {
    const run = ctrl.observation()?.run;
    if (!run || !isRunning()) return;
    const waiting = ctrl
      .pendingInteractions()
      .some(({ execution }) => execution.runId === run.runId);
    if (ctrl.stoppingTarget()?.phase === 'pending') return 'Stopping reply…' as const;
    return currentWorkStatus(run, ctrl.livePreview(), waiting);
  });

  const liveTurn = computed(() =>
    platform.os === 'ios' &&
    !isBaka() &&
    workStatus() &&
    ctrl.runTarget()?.runId === ctrl.observation()?.run?.runId
      ? liveHistoryTurn(turns(), ctrl.observation()?.run)
      : undefined,
  );
  const liveStart = computed(() => liveStartedAt(historyRows(), ctrl.observation()?.run));
  const liveProps = computed(() => {
    const status = workStatus();
    if (!status) return undefined;
    const preview = ctrl.livePreview();
    const run = ctrl.observation()?.run;
    const ordinaryIos = platform.os === 'ios' && !isBaka();
    const sameRun = run && run.runId === ctrl.runTarget()?.runId;
    const action =
      ordinaryIos && sameRun && preview.runId === run.runId
        ? currentRunningAction(status, preview)
        : undefined;
    const activeTool = action ? preview.tools.findLast((tool) => tool.running) : undefined;
    return {
      compact: isBaka(),
      workStatus: status,
      detail: isBaka()
        ? ''
        : currentThinkingSummary(status, preview, ctrl.runTarget()?.runId, historyRows()),
      waiting: status === 'Waiting for your response',
      runningTools:
        !ordinaryIos || preview.runId === run?.runId
          ? preview.tools.filter((tool) => tool.running).length
          : 0,
      lightweight: ordinaryIos,
      startedAt: ordinaryIos && sameRun ? liveStart() : undefined,
      active: ordinaryIos && props.active() && lifecycle() === 'active',
      action: action ? tr(action) : undefined,
      actionIcon:
        activeTool?.name === 'Shell' || activeTool?.name === 'exec'
          ? ('terminal' as const)
          : ('puzzle' as const),
    };
  });

  const availableHeight = signal(windowSize().height);
  const hasReferences = () => !ctrl.isRoom() && !!(quotes().length || links().length);
  const hasQueueDock = () => !!(ctrl.queuedMessages().length || queueEditor() || ctrl.queueError());
  const hasDeliveryDock = () => !!(ctrl.pendingSends().length || ctrl.steeringMessages().length);
  const composerInputHeight = () => Math.max(30, type.body.lineHeight * fontScale() + 8);
  // Three lines on a short screen leave the attachment strip and the last reply visible.
  const inputLimit = () => Math.max(composerInputHeight(), availableHeight() < 320 ? 72 : 116);
  const transcriptReserve = () => 112 + (hasLivePreview() ? 44 : 0);
  const deliveryReserve = () =>
    keyboardFrame().height ? pendingDockLimits.compactDelivery : pendingDockLimits.delivery;
  const dockReserve = () =>
    sideDraft
      ? 0
      : (hasQueueDock() ? pendingDockLimits.queue : 0) +
        (hasDeliveryDock() ? deliveryReserve() : 0);
  // Decide which controls fit independently of the draft and the dock's expanded state.
  const compact = computed(
    () =>
      availableHeight() <
      inputLimit() +
        transcriptReserve() +
        dockReserve() +
        (attachmentCount() ? attachmentStripReserve() : 0) +
        (hasReferences() ? draftQuoteHeight() : 0),
  );

  const showContext = () => !searching() && !compact() && !keyboardFrame().height;
  const backend = ctrl.selectedBackend;
  const modelSelection = computed(() => resolveModelSelection(backend(), ctrl.models()));
  const selectedModel = () => modelSelection()?.choice;
  const modelLocked = () =>
    !hostOnline() || !!ctrl.selectingModel() || ctrl.sending() || ctrl.continueRequestBusy();
  const currentModelLabel = () => {
    const selected = backend();
    return (
      selectedModel()?.displayLabel ??
      selectedModel()?.label ??
      (selected?.kind === 'model'
        ? selected.modelId
        : (selected?.selection.settings.model ?? selected?.selection.executor ?? tr('Default')))
    );
  };
  const usage = chatUsage(
    rootId,
    () => props.active() && !ctrl.isRoom() && hostOnline() && lifecycle() === 'active',
    backend,
  );
  const usageWindow = computed(() => {
    const reading = usage();
    if (!reading) return null;
    const summary = summarizeComposerUsage(reading.limits, undefined, currentModelLabel());
    return summary?.kind === 'window' ? summary.limit : null;
  });
  const contextMetrics = computed(() => {
    const selected = backend();
    const metrics = ctrl.observation()?.metrics;
    if (!metrics || !selected) return null;
    if (selected.kind === 'model') {
      return selected.connectionId === metrics.connectionId && selected.modelId === metrics.modelId
        ? metrics
        : null;
    }
    return !metrics.connectionId &&
      (!selected.selection.settings.model || selected.selection.settings.model === metrics.modelId)
      ? metrics
      : null;
  });
  const modelMenuItems = () => {
    const selected = selectedModel();
    return choiceMenuItems(
      ctrl.models().map((model) => modelOption(model, backendKey(model.selection))),
      selected && backendKey(selected.selection),
    );
  };
  const handleSelectModel = async (id: string) => {
    if (!props.active() || ctrl.isRoom() || modelLocked()) return;
    const match = ctrl.models().find((model) => backendKey(model.selection) === id);
    if (match && match !== selectedModel()) {
      closeThinking();
      if (
        (await ctrl.selectModel(match.selection)) === 'changed' &&
        props.active() &&
        selectedModel() &&
        backendKey(selectedModel()!.selection) === id
      )
        hapticSelection();
    }
  };

  const levels = computed(() => {
    if (sideDraft || ctrl.isRoom() || !backend()) return [];
    const supported = selectedModel()?.thinkingLevels ?? [];
    return backend()?.kind === 'model' ? supported.filter(isThinkingLevel) : supported;
  });
  const confirmedThinking = () => backendThinking(modelSelection()?.backend ?? null);
  const thinkingOpen = signal(false);
  const thinkingStops = computed(() => [null, ...levels()]);
  // A retained slider must not carry a drag across a different target or stop list.
  const thinkingContext = computed(() => {
    const selected = backend();
    const connection = generation();
    return selected && connection != null
      ? JSON.stringify([backendKey(selected), connection, thinkingStops()])
      : null;
  });
  type ThinkingPreview = { level: string | null; context: string; saving: boolean };
  const preview = signal<ThinkingPreview | null>(null);
  const thinkingLevel = () => {
    const value = preview();
    const level = value && value.context === thinkingContext() ? value.level : confirmedThinking();
    return thinkingStops().includes(level) ? level : null;
  };
  const canPickThinking = () => thinkingStops().length > 1;
  const thinkingAvailable = () => canPickThinking() && !compact();
  const thinkingDisabled = () => !thinkingAvailable() || (modelLocked() && !thinkingOpen());
  const closeThinking = () => {
    thinkingOpen.set(false);
    if (!preview()?.saving) preview.set(null);
  };
  const openThinking = () => {
    if (props.active() && thinkingAvailable() && !modelLocked()) thinkingOpen.set(true);
  };
  effect(() => {
    if (!props.active() || !thinkingAvailable() || !hostOnline()) closeThinking();
    const value = preview();
    if (value && !value.saving && value.context !== thinkingContext()) preview.set(null);
  });
  const canEditThinking = (context: string) =>
    props.active() &&
    thinkingOpen() &&
    thinkingAvailable() &&
    !modelLocked() &&
    context === thinkingContext();
  const changeThinking = async (
    context: string,
    level: string | null,
    phase: 'preview' | 'commit',
  ) => {
    if (!canEditThinking(context)) return;
    const current = thinkingLevel();
    if (phase === 'preview' && current === level) return;
    hapticSelection(current, level);
    if (level === confirmedThinking()) {
      preview.set(null);
      return;
    }
    const pending: ThinkingPreview = { level, context, saving: phase === 'commit' };
    preview.set(pending);
    if (!pending.saving) return;
    try {
      await ctrl.selectModel(withThinkingLevel(modelSelection()!.backend, level));
    } finally {
      if (preview() === pending) preview.set(null);
    }
  };

  const detailsOpen = signal<'info' | 'invites' | null>(null);
  const roomSpace = useRoomSpaceLayout({
    rootId,
    sessionId,
    generation,
    active: props.active,
    enabled: ctrl.isRoom,
    roomState: ctrl.roomState,
    guest: false,
  });
  const tocOpen = signal(false);
  const entries = computed(() =>
    tocOpen()
      ? turns().flatMap((turn) => {
          if (turn.role !== 'user' || turn.goalObjective !== undefined) return [];
          const label =
            turn.bodies[0]?.text.trim() ||
            turn.attachments?.items[0]?.name ||
            turn.quotes?.[0]?.text ||
            tr('Question');
          return [{ key: turn.key, label: label.slice(0, 240) }];
        })
      : [],
  );
  const computer = signal<RunTarget | null>(null);
  const closeComputer = () => computer.set(null);
  const chatUnobstructed = () =>
    !pending &&
    lifecycle() === 'active' &&
    !isPairingModalOpen() &&
    composerAvailable() &&
    !codeBlockOpen() &&
    !attachmentPreview.state() &&
    !replyImage() &&
    !detailsOpen() &&
    !tocOpen() &&
    !goalOpen() &&
    !familyOpen() &&
    !workSheetOpen() &&
    !sideList() &&
    !thinkingOpen() &&
    !composerSheet() &&
    moving() === null;
  const inlineAvailable = () => chatUnobstructed() && network().online && !searching();
  const deckAvailable = () => inlineAvailable() && !computer();
  const previewRun = () =>
    platform.os === 'ios' &&
    inlineAvailable() &&
    !hasInteractions() &&
    activeHostInfo(rootId)?.endpoints.includes('computer')
      ? ctrl.runTarget()
      : null;
  effect(() => {
    const open = computer();
    if (!open) return;
    const current = previewRun();
    if (current?.runId !== open.runId || current.generation !== open.generation) closeComputer();
  });
  const computerAction = () => {
    const run = previewRun();
    if (!run) return null;
    const hide = computer() !== null;
    return {
      id: (hide ? 'hide:' : 'preview:') + JSON.stringify(run),
      label: hide ? tr('Hide computer preview') : tr('Computer preview'),
      icon: 'laptopcomputer',
    };
  };
  const openDetails = (section: 'info' | 'invites' = 'info') => {
    if (!props.active() || detailsOpen()) return;
    closeSearch();
    closeThinking();
    inputRef?.blur();
    detailsOpen.set(section);
    if (!ctrl.isRoom()) void ctrl.refreshDetails();
  };
  effect(() => {
    if (!props.active() || isPairingModalOpen() || dictation.active() || codeBlockOpen())
      closeSearch();
    if (!props.active()) {
      detailsOpen.set(null);
      tocOpen.set(false);
    }
  });

  const visibleRows = signal<readonly { key: string; index: number }[]>([]);
  const visibleRowKeys = computed(() => new Set(visibleRows().map(({ key }) => key)));
  const visibleRange = (): readonly [number, number] | undefined => {
    const rows = visibleRows();
    if (rows.length) return [rows[0].index, rows.at(-1)!.index];
  };
  const topReplyKey = computed(() =>
    props.active() && !ctrl.isRoom() ? firstVisibleReplyKey(turns(), visibleRange()) : undefined,
  );
  const outline = signal<ReplyOutline & { key: string; row: ViewRef }>();
  const sectionOrigin = signal<{ key: string; viewOffset: number }>();
  const readingWidth = signal(0);
  let sectionRequest = 0;
  const clearSections = () => {
    sectionRequest++;
    sectionOrigin.set(undefined);
  };
  effect(() => {
    generation();
    props.active();
    readingWidth();
    fontScale();
    clearSections();
  });

  type SentTarget = { quote: SentQuote; from: AgentHistoryChunk };
  type QuoteJump =
    | { kind: 'seeking'; draftId?: number; generation: number | undefined }
    | { kind: 'position'; key: string; offset: number; fromEnd: boolean };
  const quoteJump = signal<QuoteJump | null>(null);
  const cancelJump = () => quoteJump.set(null);
  const scrollToBottom = (animated = true) => {
    openedTranscript = true;
    closeSearch();
    ctrl.leaveRoomWindow();
    cancelJump();
    clearSections();
    followLatest.set(true);
    transcriptRef()?.scrollToEnd({ animated });
    if (!animated) awaySince.set(null);
  };

  const startEarlier = (retry = false) => {
    if (
      !props.active() ||
      ctrl.loading() ||
      !!ctrl.roomWindow() ||
      !hasMoreBefore() ||
      loadingEarlier() ||
      ctrl.earlierFailed() !== retry
    )
      return;
    pagingDrag = undefined;
    const restoreShortTail = !reading.canScroll() && followLatest();
    const connection = generation();
    followLatest.set(false);
    void ctrl.loadEarlier(retry).then(async () => {
      if (!restoreShortTail || !props.active() || searching() || generation() !== connection)
        return;
      const position = await transcriptRef()?.measureScrollPosition();
      if (
        props.active() &&
        !searching() &&
        generation() === connection &&
        !loadingEarlier() &&
        !reading.canScroll() &&
        (!position || (position.index === 0 && position.offset <= 1))
      ) {
        followLatest.set(true);
      }
    });
  };
  const loadEarlierFromDrag = () => {
    if (
      (!hostOnline() || !ctrl.historyLoaded()) &&
      props.active() &&
      moreLocal() &&
      localRows().length
    ) {
      followLatest.set(false);
      void earlierLocal(localRows()[0].order);
    } else if (props.active() && pagingDrag !== undefined && pagingDrag === generation())
      startEarlier();
  };

  const expandedUserMessages = signal<ReadonlySet<string>>(new Set());
  const toggleUserMessage = (key: string) =>
    expandedUserMessages.update((previous) => {
      const next = new Set(previous);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  const footerExpanded = signal<string | undefined>(undefined);
  const liveSegment = () => {
    const run = ctrl.observation()?.run;
    if (!run || !workStatus()) return undefined;
    return liveActivitySegment(turns(), run);
  };
  effect(() => {
    const expanded = footerExpanded();
    if (!expanded) return;
    const segment = liveSegment();
    if (expanded !== segment) {
      footerExpanded.set(undefined);
      return;
    }
    const turn = liveTurn();
    if (!turn) return;
    expandedTurns.update((previous) => new Set([...previous, turn.activityKey]));
    footerExpanded.set(undefined);
  });
  const activityReads = signal<Record<string, ActivityRead | undefined>>({});
  effect(() => {
    expandedTurns();
    expandedUserMessages();
    clearSections();
  });
  const turnPages = new Map<
    string,
    {
      generation: number;
      through: number | null;
      read: Promise<AgentHistoryChunk[] | undefined>;
    }
  >();
  const toggleActivity = (key: string) =>
    expandedTurns.update((previous) => {
      const next = new Set(previous);
      if (!next.delete(key)) next.add(key);
      return next;
    });

  const liveFence = () => {
    const fence = ctrl.historyFence();
    if (props.active() && fence?.generation === generation()) return fence;
  };
  const selectionGeneration = () =>
    !pending && !ctrl.isRoom() && hostOnline() ? liveFence()?.generation : undefined;
  const replyImage = signal<readonly HistoryRow[] | null>(null);
  const previewImage = (rows: readonly HistoryRow[]) => {
    if (codeBlockOpen() || replyImage()) return;
    closeSearch();
    inputRef?.blur();
    replyImage.set(rows);
  };
  const shareScope = computed(() =>
    props.active() && !ctrl.isRoom() ? { generation: generation() } : undefined,
  );
  effect(() => {
    shareScope();
    cleanup(() => replyImage.set(null));
  });
  const selection = createMessageSelection({
    previewImage,
    generation: selectionGeneration,
    canQuote,
    quote: addReplies,
    turns,
    hasMoreBefore,
    expanded: (key) => expandedUserMessages().has(key),
    compact: () => windowSize().width < 600,
  });
  let announcedCount: number | null = null;
  const selectedCount = computed(() => (selection.active() ? selection.count() : null));
  effect(() => {
    const count = selectedCount();
    if (count === announcedCount) return;
    if (count !== null) {
      if (!props.active() || lifecycle() !== 'active') return;
      announce(tr('{count} selected', { count: formatCount(count) }));
    }
    announcedCount = count;
  });
  const editableDrop = () =>
    ctrl.observation()?.session.archived === false &&
    !selection.active() &&
    !ctrl.sending() &&
    !dictation.active() &&
    !queueEditor() &&
    moving() === null &&
    !composerSheet() &&
    !codeBlockOpen() &&
    !attachmentPreview.state() &&
    !searching() &&
    !replyImage() &&
    !picker() &&
    !goalOpen() &&
    !familyOpen() &&
    !workSheetOpen() &&
    !sideList() &&
    !thinkingOpen() &&
    !detailsOpen() &&
    !tocOpen();
  const drop = attachments?.dropTarget(editableDrop);
  effect(() => {
    if (drop?.review()) inputRef?.blur();
  });
  const dropHint = () =>
    drop?.listening() && drop.hovering() ? tr('Release to preview') : undefined;
  // Short pages hide the context pill. Reuse the title there instead of covering messages.
  const headerTitle = () =>
    (compact() || keyboardFrame().height ? dropHint() : undefined) ?? sessionTitle();
  const canSelect = () =>
    selectionGeneration() !== undefined &&
    composerAvailable() &&
    !dictation.active() &&
    !composing() &&
    !ctrl.sending();
  // The file page needs the session scope while this chat is covered.
  const fileDragScope = computed(() =>
    mainDraft() &&
    !pending &&
    editableDrop() &&
    !composing() &&
    !attachments?.picking() &&
    !drop?.review() &&
    !quoteLimitReached() &&
    ctrl.historyFence()?.generation === generation()
      ? dragScope(rootId, sessionId, generation())
      : undefined,
  );
  const referenceScope = computed(() => (drop?.listening() ? fileDragScope() : undefined));
  const composerDrop = chatDrag(() => {
    const scope = referenceScope();
    if (!scope) return;
    return {
      scope,
      key: '',
      event(key: string) {
        const current = () => referenceScope() === scope;
        if (!current()) return;
        const ref = dragReference(key);
        if (ref?.kind !== 'message') return;
        const turn = turns().find((turn) => turn.key === ref.id);
        if (turn && selection.candidate(turn)?.quotable) void addReplies([turn], current);
      },
    };
  });
  const startSelecting = (turn?: DisplayTurn) => {
    if (!canSelect()) return;
    const initial = turn && selection.candidate(turn);
    if (turn && !initial) return;
    closeSearch();
    inputRef?.blur();
    suggestions.focused.set(false);
    unbindComposerSend();
    closeThinking();
    composerSheet.set(null);
    sectionRequest++;
    selection.enter(initial);
  };
  const readFoldedTurn = (
    anchor: AgentHistoryChunk,
    fence: HistoryFence,
    wanted?: () => boolean,
  ) => {
    const key = anchor.runId ?? historyAddressKey(anchor.position);
    const existing = turnPages.get(key);
    if (existing?.generation === fence.generation && existing.through === fence.through)
      return existing.read;
    if (wanted) return ctrl.readHistoryDetail(anchor, 'turn', fence, wanted);
    const read = ctrl.readHistoryDetail(anchor, 'turn', fence, () => true);
    const entry = { generation: fence.generation, through: fence.through, read };
    turnPages.set(key, entry);
    const forget = () => {
      if (turnPages.get(key) === entry) turnPages.delete(key);
    };
    void read.then((rows) => {
      if (!rows) forget();
    }, forget);
    return read;
  };
  const fullReply = async (
    anchor: AgentHistoryChunk,
    selected: readonly HistoryRow[],
    wanted?: () => boolean,
    snapshot = liveFence(),
  ) => {
    if (!snapshot) return;
    const rows = await readFoldedTurn(anchor, snapshot, wanted);
    if (!rows || liveFence()?.generation !== snapshot.generation || (wanted && !wanted())) return;
    return foldedReplySegment(assembleHistoryRows(rows), selected, historyField);
  };

  async function addReplies(selected: readonly SelectionTurn[], current: () => boolean) {
    const fence = liveFence();
    if (!fence || !current()) return false;
    const wanted = () => current() && liveFence()?.generation === fence.generation;
    const additions: Omit<DraftQuote, 'id'>[] = [];
    try {
      for (const turn of selected) {
        const bodies = turn.folded
          ? await fullReply(turn.folded, turn.bodies, wanted, fence)
          : turn.bodies;
        if (!current()) return false;
        const rows =
          bodies && replyQuoteRows(bodies, turn.folded ? turn.bodies : undefined, historyField);
        if (!wanted() || !rows?.length || !bodies?.every(isCompleteHistoryRow)) {
          showToast(tr('Refresh and try again.'));
          return false;
        }
        additions.push(
          messageQuote(
            rows[0],
            rows.map((row) => row.text).join('\n\n'),
            rows.length > 1 ? rows : undefined,
          ),
        );
        if (exceedsQuoteLimit(quotes(), additions, quoteLimit)) {
          showToast(tr('Quote limit reached ({count})', { count: quoteLimit }));
          return false;
        }
      }
      if (!appendDraftQuotes(rootId, sessionId, additions)) return false;
      hapticSelection();
      return true;
    } catch (cause) {
      if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
      return false;
    }
  }

  const activityTurns = computed(
    () =>
      new Map(
        turns()
          .filter((turn) => turn.folded || turn.groups.length)
          .map((turn) => [turn.activityKey, turn]),
      ),
  );
  const activityFingerprint = (turn: DisplayTurn, fence: HistoryFence) =>
    JSON.stringify([
      fence.generation,
      turn.folded
        ? ['folded', turn.folded.runId, turn.folded.foldedWork]
        : turn.groups.map((row) => [
            historyAddressKey(row.position),
            row.work,
            row.timing?.finished ? null : fence.through,
          ]),
    ]);
  const readActivity = async (turn: DisplayTurn, fence: HistoryFence, fingerprint: string) => {
    const key = turn.activityKey;
    const update = (state: ActivityRead | undefined) =>
      activityReads.update((reads) => ({ ...reads, [key]: state }));
    const previous = activityReads()[key];
    if (previous?.kind === 'loading' && previous.generation === fence.generation) return;
    const cached = previous?.generation === fence.generation ? previous : undefined;
    const request: ActivityRead = {
      kind: 'loading',
      fingerprint,
      generation: fence.generation,
      value: cached?.value,
    };
    // Finish this read at its own fence. Changes that arrive in flight are
    // picked up once, at the latest fence, after publishing this result.
    const current = () =>
      activityReads()[key] === request &&
      liveFence()?.generation === fence.generation &&
      activityTurns().has(key);
    update(request);
    try {
      const value: HistoryRow[] = [];
      const rows = turn.folded ? await readFoldedTurn(turn.folded, fence) : turn.groups;
      if (!rows || !current()) return;
      // Turn pages can split a prose row; join it before collecting it.
      for (const row of assembleHistoryRows(rows)) {
        const anchor = row.first;
        if (anchor.work) {
          const steps = await ctrl.readHistoryDetail(anchor, 'steps', fence, () => !!current());
          if (!steps || !current()) return;
          for (const step of assembleHistoryRows(steps)) value.push(step);
        } else if (anchor.role !== 'user' && !anchor.finalOutput) {
          value.push(row);
        }
      }
      if (current()) update({ ...request, kind: 'ready', value });
    } catch (cause) {
      if (current()) {
        update({ ...request, kind: 'failed' });
        showToast(cause instanceof Error ? cause.message : String(cause));
      }
    } finally {
      if (activityReads()[key] === request) update(cached);
    }
  };
  effect(() => {
    const expanded = expandedTurns();
    if (!expanded.size) return;
    const fence = liveFence();
    if (!fence) return;
    const byKey = activityTurns();
    const reads = activityReads();
    for (const key of expanded) {
      const turn = byKey.get(key);
      if (!turn) continue;
      const fingerprint = activityFingerprint(turn, fence);
      if (reads[key]?.fingerprint !== fingerprint) void readActivity(turn, fence, fingerprint);
    }
  });
  const retryActivity = (key: string) => {
    const fence = liveFence();
    const turn = activityTurns().get(key);
    if (fence && turn) void readActivity(turn, fence, activityFingerprint(turn, fence));
  };
  const activityDetail = (key: string) => {
    const read = activityReads()[key];
    if (read?.generation === generation()) return read;
  };

  const openFiles = () => {
    if (isBaka() || !props.onOpenProjectFiles) return;
    closeSearch();
    inputRef?.blur();
    props.onOpenProjectFiles(
      {
        ...props.item,
        session: session(),
      },
      fileDragScope,
    );
  };

  const history = computed(() => {
    const entries: string[] = [];
    for (const turn of turns()) {
      const row = turn.bodies[0];
      if (
        turn.role === 'user' &&
        row &&
        !row.first.origin &&
        row.first.field === 'body' &&
        row.first.position.kind === 'live' &&
        isCompleteHistoryRow(row)
      )
        entries.push(row.text.replace(/\r\n?/g, '\n'));
    }
    return dedupePromptHistory(entries);
  });
  const suggestions = createSuggestions({
    rootId,
    sessionId,
    composing,
    enabled: () =>
      mainDraft() &&
      composerAvailable() &&
      !dictation.active() &&
      !ctrl.sending() &&
      !ctrl.selectingModel() &&
      !thinkingOpen() &&
      !composerSheet() &&
      !detailsOpen() &&
      !familyOpen() &&
      !workSheetOpen() &&
      !goalOpen(),
    input: () => inputRef,
    display,
    source: composerSource,
    insert: insertComposer,
    backend: ctrl.selectedBackend,
    commands: composerCommands,
    history,
    empty: () => !ctrl.hasDraftEdits(),
  });
  const mention = computed(() => {
    if (
      !ctrl.isRoom() ||
      composing() ||
      !suggestions.focused() ||
      !composerAvailable() ||
      ctrl.sending() ||
      detailsOpen() ||
      composerSheet()
    )
      return null;
    const range = suggestions.caret();
    return range && validSelection(composerText(), range)
      ? draftCompletion(display(), range, roomMentionAt)
      : null;
  });
  const dismissedMention = signal<ReturnType<typeof roomMentionAt>>(null);
  const mentionChoices = computed(() => {
    const current = mention();
    if (!current || current === dismissedMention()) return [];
    const query = current.query.toLowerCase();
    const roster = members();
    return [...roster.values()].filter(
      (member) =>
        !member.unavailable &&
        !member.archived &&
        (memberName(member, roster, { includeGuestFallback: true }).toLowerCase().includes(query) ||
          member.roleName?.toLowerCase().includes(query)),
    );
  });
  const pickMention = (member: RoomMember) => {
    const range = mention();
    if (!range) return;
    inputRef?.focus();
    insertComposer(
      range,
      formatInlineMention(
        roomMemberId(member),
        memberName(member, members(), { includeGuestFallback: true }),
      ),
    );
  };
  const MessageCaption = (props: { row: DisplayTurn | RoomTranscriptRow; body?: HistoryRow }) => (
    <If
      when={
        !editingLayout() && showsDetails(props.body?.key ?? props.row.key)
          ? messageCaption(props.row, props.body)
          : ''
      }
    >
      {(details) => (
        <Text
          style={{
            ...type.caption,
            color: token('muted-foreground'),
            marginTop: 4,
            textAlign: messageAlignment(props.row),
          }}
        >
          {details()}
        </Text>
      )}
    </If>
  );
  const reports = computed(() => attachmentReports(historyRows()));
  const liveTurnId = () => liveReplyTurnId(ctrl.observation()?.run, ctrl.livePreview().runId);
  const imagesFor = (
    turn: AgentHistoryChunk | string | (() => string | undefined) | undefined,
  ) => ({
    artifact: (url: string) =>
      replyAttachment(url, sessionId, typeof turn === 'function' ? turn() : turn, reports),
    canPreview: () =>
      props.active() && generation() !== undefined && !codeBlockOpen() && !selection.active(),
    inlineImage: attachmentPreview.inlineImage,
    onPreviewImage: openPreview,
    imageActions(id: string, url: string) {
      const image = attachmentPreview.cachedReplyImage(id, url);
      if (image) return { name: image.name, draft: imageDraftAction(image) };
    },
  });
  const AssistantBody = (props: {
    turn: DisplayTurn;
    row: HistoryRow;
    citations?: ReturnType<typeof mountedCitations>;
    projected: boolean;
    share?: ReplyShare;
    publishOutline?: (value: ReplyOutline) => () => void;
    hasReplyMenu?: boolean;
    onSelectMessages?: () => void;
  }) => (
    <View
      testID="chat-agent"
      sharedElement={props.projected && isFinalBody(props.row) ? replySource(props.row) : undefined}
      style={{ gap: 2 }}
    >
      <MessageBody
        sessions={specSessions}
        publishOutline={
          props.publishOutline &&
          isCompleteHistoryRow(props.row) &&
          !(
            props.row.last.position.kind === 'live' &&
            props.row.last.timing &&
            !props.row.last.timing.finished
          )
            ? props.publishOutline
            : undefined
        }
        onLink={onLink}
        onShareFile={shareWorkspaceFile}
        row={props.row}
        citations={props.citations?.markers.get(props.row.key)}
        passages={passages().get(props.row.key)}
        media={imagesFor(props.row.first)}
        details={
          props.hasReplyMenu && detailsKey(props.turn, props.row) === props.turn.key
            ? undefined
            : detailsAction(detailsKey(props.turn, props.row))
        }
        share={props.share}
        onSelectMessages={isFinalBody(props.row) ? props.onSelectMessages : undefined}
        selecting={editingLayout()}
        canQuote={canQuote()}
        onQuote={quoteMessage}
        onComment={canComment() ? commentMessage : undefined}
        onAskSide={props.projected && canBranch() && rowAnchor(props.row) ? askAboutRow : undefined}
      />
      <If when={detailsKey(props.turn, props.row) !== props.turn.key}>
        <MessageCaption row={props.turn} body={props.row} />
      </If>
      <If
        when={
          props.projected && canBranch() && props.row.first.position
            ? sideAtAnchor().get(historyAddressKey(props.row.first.position))
            : undefined
        }
      >
        {(items) => (
          <Button
            accessibilityLabel={
              items().some((item) => item.activity === 'waiting')
                ? tr('{title} · Waiting for your response', {
                    title: tr('Side questions ({count})', {
                      count: items().length,
                    }),
                  })
                : tr('Side questions ({count})', { count: items().length })
            }
            class="active:opacity-60"
            style={{
              minHeight: 44,
              minWidth: 44,
              alignSelf: 'flex-start',
              justifyContent: 'center',
            }}
            onPress={() => {
              closeSearch();
              if (items().length === 1)
                openSide(items()[0], sideSource(historyAddressKey(props.row.first.position)));
              else
                sideList.set({
                  kind: 'anchor',
                  key: historyAddressKey(props.row.first.position),
                });
            }}
          >
            <View
              sharedElement={sideSource(historyAddressKey(props.row.first.position))}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 6,
                borderRadius: 12,
                paddingHorizontal: 8,
                paddingVertical: 4,
                backgroundColor: token('inline-card'),
              }}
            >
              <Icon name="sideQuestion" size={14} color={token('muted-foreground')} />
              <Text style={{ ...type.footnote, color: token('foreground') }}>
                {formatCount(items().length)}
              </Text>
              <If when={items().some((item) => item.activity === 'waiting')}>
                <StatusDot kind="waiting" size={7} />
              </If>
            </View>
          </Button>
        )}
      </If>
    </View>
  );

  let headSize: { key: string; height: number } | undefined;
  const messageRows = new Map<string, ViewRef>();
  const strokeMode = signal<'starting' | 'extending' | null>(null);
  // Reflowing replies under the fingers makes List re-anchor and sweep untouched messages.
  const editingLayout = computed(() => selection.active() && strokeMode() !== 'starting');
  let firstDown: number | undefined;
  let stroke: ReturnType<typeof scrollingSelectionStroke>;
  const endStroke = () => {
    firstDown = undefined;
    stroke?.cancel();
    stroke = undefined;
    strokeMode.set(null);
  };
  let historyStart: AgentHistoryChunk | undefined;
  effect(() => {
    const first = ctrl.chunks()[0];
    finishOnPrepend(historyStart, first, stroke);
    historyStart = first;
  });
  const strokeGeneration = computed(selectionGeneration);
  effect(() => {
    strokeGeneration();
    cleanup(endStroke);
  });
  const canStroke = () =>
    !searching() &&
    (selection.active() ? selectionGeneration() !== undefined && !selection.busy() : canSelect());
  effect(() => {
    if (!selection.active() || selection.busy()) endStroke();
  });
  const applyStroke = (keys: string[]) => {
    const starting = !selection.active();
    batch(() => {
      for (const key of keys) {
        const index = selection.index(key);
        if (index === undefined) continue;
        const turn = turns()[index];
        if (!selection.active()) {
          startSelecting(turn);
          continue;
        }
        const message = selection.candidate(turn);
        if (message && !selection.selected(message)) selection.toggle(message);
      }
    });
    if (starting && selection.active()) return selection.cancel;
  };
  const passages = computed(() => {
    const result = new Map<string, Passage[]>();
    if (platform.os !== 'ios' || editingLayout()) return result;
    const add = (key: string, mark: Passage) => {
      const items = result.get(key);
      if (items) items.push(mark);
      else result.set(key, [mark]);
    };
    const focus = focusPassage();
    if (focus?.kind === 'history') {
      add(focus.sourceKey, {
        id: 'history',
        title: tr('Quote'),
        text: focus.text,
        active: true,
        reveal: focus,
      });
    }
    const editing = quoteNote();
    for (const quote of quotes()) {
      const { id, sourceKey, reference } = quote;
      if (
        reference.isReply ||
        reference.source?.truncated ||
        (reference.source && reference.source.sessionId !== sessionId)
      )
        continue;
      const reveal = focus?.kind === 'draft' && focus.id === id ? focus : undefined;
      add(sourceKey, {
        id: 'draft/' + id,
        text: reference.text,
        title: reference.note ? tr('Edit comment') : tr('Add comment'),
        active:
          !!reference.note ||
          !!reveal ||
          !!sideDraft ||
          (editing?.kind === 'edit' && editing.quote.id === id),
        reveal,
        press: () => {
          if (!props.active() || sideDraft?.busy() || ctrl.sending()) return;
          inputRef?.blur();
          quoteNote.set({ kind: 'edit', quote });
        },
      });
    }
    if (canBranch() && sideQuotes) {
      const loaded = sideQuotes();
      for (const item of sideCatalog.sessions() ?? []) {
        for (const [i, quote] of (loaded.get(item.id) ?? []).entries()) {
          const key = resolvePassage()(quote, sessionId);
          if (key)
            add(key, {
              id: 'side/' + item.id + '/' + i,
              title: item.title || tr('Side Question'),
              text: quote.text,
              active: activeSide() === item.id,
              press: () => {
                activeSide.set(item.id);
                openSide(item);
              },
            });
        }
      }
    }
    return result;
  });
  const publicationAnchor = (turn: DisplayTurn) => {
    const { position, order, turnId } = turn.first;
    if (ctrl.observation()?.run?.turnId !== turnId) return { position, order };
  };
  const publicationText = (publication: BakaPublication) =>
    publication.files?.body ?? publication.text;
  const publicationQuote = (
    turn: DisplayTurn,
    publication: BakaPublication,
    text = publicationText(publication),
  ) => ({
    sourceKey: publication.part,
    anchor: publicationAnchor(turn),
    reference: {
      text: trimHostWhitespace(text),
      label: assistantName(),
      sourceMessageId: publication.part,
      sourceTurnId: turn.first.turnId,
      source: quoteOrigin(),
    },
  });
  const PublicationBody = (props: { turn: DisplayTurn; publication: BakaPublication }) => {
    const content = () => (
      <ReplyMarkdown
        sessions={specSessions}
        part={props.publication.part}
        body={publicationText(props.publication)}
        selectable={platform.os === 'ios' ? undefined : true}
        passages={passages().get(props.publication.part)}
        options={{ preserveLineBreaks: true }}
        styles={{
          paragraph: { ...type.body, color: token('foreground') },
        }}
        onShareFile={shareWorkspaceFile}
        media={imagesFor(props.turn.first)}
        onLink={onLink}
      />
    );
    if (platform.os !== 'ios') return content();
    const quote = (text: string) => publicationQuote(props.turn, props.publication, text);
    return (
      <QuoteSelectionArea
        row={props.publication}
        quotable
        selecting={editingLayout()}
        canQuote={canQuote()}
        onQuote={(text) => addQuote(quote(text))}
        onComment={canComment() ? (text) => commentQuote(quote(text)) : undefined}
        onAskSide={
          canBranch() && publicationAnchor(props.turn)
            ? (text) => {
                const selected = quote(text);
                if (!selected.anchor) return false;
                return askSide(
                  { kind: 'row', anchor: selected.anchor, preview: text.slice(0, 80) },
                  draftQuote(selected.sourceKey, selected.reference, selected.anchor),
                );
              }
            : undefined
        }
      >
        {content()}
      </QuoteSelectionArea>
    );
  };

  const AgentTranscriptItem = (props: {
    turn: DisplayTurn;
    onLocate: (target: SentTarget) => void;
  }) => {
    const key = () => props.turn.key;
    const candidate = computed(() => selection.candidate(props.turn));
    const rowNode = signal<ViewRef | null>(null);
    let mounted = true;
    cleanup(() => {
      mounted = false;
    });
    effect(() => {
      const node = rowNode();
      const rowKey = key();
      if (!node) return;
      messageRows.set(rowKey, node);
      cleanup(() => {
        if (messageRows.get(rowKey) === node) messageRows.delete(rowKey);
      });
    });
    const share = computed(() => {
      if (ctrl.isRoom() || editingLayout() || props.turn.role !== 'assistant') return;
      const reply = candidate()?.exportable;
      if (!reply) return;
      return replyShare(
        reply,
        () => {
          const scope = shareScope();
          return () =>
            mounted &&
            !!scope &&
            scope === shareScope() &&
            !selection.active() &&
            unchanged(reply, candidate()?.exportable);
        },
        previewImage,
      );
    });
    const drag = chatDrag(() => {
      const scope = referenceScope();
      if (scope && candidate()?.quotable) return { scope, key: 'message:' + props.turn.key };
    });
    const select = () => startSelecting(props.turn);
    const hasReply = () =>
      props.turn.bodies.length > 0 && (!hasMoreBefore() || props.turn.key !== turns()[0]?.key);
    const actions = createReplyActions(
      () => props.turn,
      fullReply,
      quoteLimitReached,
      () => liveFence() !== undefined,
    );
    return (
      <View
        ref={(view) => {
          rowNode.set(view);
        }}
        style={{ flexDirection: 'row' }}
      >
        <If when={editingLayout() ? candidate() : undefined}>
          {(message) => (
            <MessageCheckbox
              sender={props.turn.role === 'user' ? tr('You') : assistantName()}
              position={selection.index(key())! + 1}
              overlay={false}
              selected={selection.selected(message())}
              disabled={selection.busy()}
              onPress={() => selection.toggle(message())}
            />
          )}
        </If>
        <View
          testID={props.turn.role === 'user' ? 'chat-user' : undefined}
          style={{ flex: 1, minWidth: 0, pointerEvents: strokeMode() ? 'none' : 'auto' }}
        >
          <SwipeReply
            disabled={selection.active() || !!strokeMode()}
            at={(props.turn.bodies.at(-1)?.first ?? props.turn.first).timestamp}
            canReply={(props.turn.role === 'user' || hasReply()) && actions.canQuote()}
            onReply={() => actions.quoteReply(appendQuote)}
          >
            <AgentMessage
              onLocate={props.onLocate}
              drag={drag}
              actions={actions}
              hasReply={hasReply()}
              turn={props.turn}
              share={share()}
              onSelectMessages={canSelect() && candidate() ? select : undefined}
            />
          </SwipeReply>
        </View>
        <If when={selection.active() && !editingLayout() ? candidate() : undefined}>
          {(message) => (
            <MessageCheckbox
              sender={props.turn.role === 'user' ? tr('You') : assistantName()}
              position={selection.index(key())! + 1}
              overlay
              selected={selection.selected(message())}
              disabled={selection.busy()}
              onPress={() => selection.toggle(message())}
            />
          )}
        </If>
      </View>
    );
  };
  const AgentMessage = (props: {
    onLocate: (target: SentTarget) => void;
    drag: (view: ViewRef) => void;
    actions: ReturnType<typeof createReplyActions>;
    hasReply: boolean;
    turn: DisplayTurn;
    share?: ReplyShare;
    onSelectMessages?: () => void;
  }) => {
    let row: ViewRef;
    const compactReply = () =>
      platform.os === 'ios' && !ctrl.isRoom() && (!isBaka() || standaloneActivity(props.turn));
    const publishOutline = (value: ReplyOutline) => {
      const target = { ...value, key: props.turn.key, row };
      outline.set(target);
      return () => outline.update((active) => (active === target ? undefined : active));
    };
    const measureHead = (height: number) => {
      if (props.turn.key === turns()[0]?.key) headSize = { key: props.turn.key, height };
    };

    const outlineRowKey = computed(() => outlineBodyKey(props.turn, topReplyKey()));
    const detail = () => activityDetail(props.turn.activityKey);
    const expanded = () => expandedTurns().has(props.turn.activityKey);
    const bodies = computed(() =>
      expanded()
        ? splitActivityBodies(props.turn, detail()?.value)
        : { middle: [], tail: props.turn.bodies },
    );
    const activity = computed(() =>
      orderedActivity(props.turn, detail()?.value, bodies().middle, bodies().tail, isBaka()),
    );
    const citations = computed(() =>
      platform.os === 'ios'
        ? mountedCitations(
            [
              ...(expanded()
                ? activity().flatMap((entry) =>
                    entry.kind === 'body' &&
                    !workerReceipt(entry.row) &&
                    (!isBaka() || entry.row.first.role === 'assistant')
                      ? [entry.row]
                      : [],
                  )
                : []),
              ...bodies().tail,
            ],
            (text, extensions) => TextView.parse(text, undefined, replyExtensions(extensions)),
          )
        : undefined,
    );
    const classifyBody = (body: HistoryRow) => {
      if (platform.os !== 'ios') return 'other' as const;
      const kind = citationRowKind(body, citations()!.hidden, () => TextView.parse(body.text));
      return kind === 'source' && workerReceipt(body) ? ('other' as const) : kind;
    };
    return (
      <If
        when={props.turn.role === 'user'}
        else={
          <View
            ref={(node) => (row = node)}
            onLayout={({ bounds }) => measureHead(bounds.size.height)}
            style={{
              width: '100%',
              gap: 4,
            }}
          >
            <ReplyActions
              sender={assistantName()}
              bottomMenu={compactReply() || !!props.turn.quiet || !!props.turn.wake}
              preserveMenuSpace={strokeMode() === 'starting' && props.hasReply}
              senderInset={selection.active() && !editingLayout() ? spacing.rowMinHeight : 0}
              menuEnabled={canShowSenderMenu({
                selecting: selection.active(),
                hasReply: props.hasReply,
              })}
              enabled={canShowReplyActions({
                selecting: editingLayout(),
                hasReply: props.hasReply,
                turn: props.turn,
                activeRunId: ctrl.runTarget()?.runId,
                isCompleteRow: isCompleteHistoryRow,
              })}
              drag={props.drag}
              details={detailsAction(props.turn.key)}
              onSelectMessages={props.onSelectMessages}
              share={props.share}
              bodies={props.turn.bodies}
              actions={props.actions}
              onQuote={quoteMessage}
              fork={canFork() ? forkReply(props.turn.bodies) : undefined}
              onAskSide={askAboutReply(props.turn.bodies)}
            >
              <CollapsibleActivity
                activity={activity()}
                classifyBody={classifyBody}
                live={
                  liveTurn()?.activityKey === props.turn.activityKey
                    ? { ...liveProps()!, extraActivity: liveActivity() }
                    : undefined
                }
                history={{
                  summary: historyActivitySummary(props.turn),
                  bakaTurn: isBaka() ? props.turn : undefined,
                  expanded: expanded(),
                  detail: detail(),
                  onToggle: () => toggleActivity(props.turn.activityKey),
                  onRetry: () => retryActivity(props.turn.activityKey),
                }}
                renderBody={(entry) => (
                  <If
                    when={workerReceipt(entry().row)}
                    else={
                      <AssistantBody
                        turn={props.turn}
                        row={entry().row}
                        citations={citations()}
                        projected={entry().projected}
                      />
                    }
                  >
                    {(receipt) => {
                      const title = () =>
                        childrenCatalog
                          .sessions()
                          ?.find((child) => child.id === receipt().sessionId)?.title ||
                        tr('Open Conversation');
                      return (
                        <Button
                          accessibilityLabel={[title(), receipt().excerpt]
                            .filter(Boolean)
                            .join(' · ')}
                          onPress={() => onLink('maka://session/' + receipt().sessionId)}
                          style={{
                            minHeight: spacing.rowMinHeight,
                            justifyContent: 'center',
                            gap: 3,
                          }}
                        >
                          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                            <Text
                              style={{
                                ...type.footnote,
                                color: token('glass-accent'),
                                flexShrink: 1,
                                numberOfLines: 1,
                                textOverflow: 'ellipsis',
                              }}
                            >
                              {title()}
                            </Text>
                            <Icon name="chevronRight" size={12} color={token('muted-foreground')} />
                          </View>
                          <If when={receipt().excerpt}>
                            <Text
                              style={{
                                ...type.footnote,
                                color: token('muted-foreground'),
                                numberOfLines: 2,
                                textOverflow: 'ellipsis',
                              }}
                            >
                              {receipt().excerpt}
                            </Text>
                          </If>
                        </Button>
                      );
                    }}
                  </If>
                )}
              />
              <CitationGroups
                items={bodies().tail}
                classify={classifyBody}
                render={(row) => (
                  <AssistantBody
                    turn={props.turn}
                    row={row()}
                    citations={citations()}
                    projected
                    share={props.share}
                    publishOutline={
                      outlineRowKey() === row().key &&
                      !expanded() &&
                      (!hasMoreBefore() || props.turn.key !== turns()[0]?.key)
                        ? publishOutline
                        : undefined
                    }
                    hasReplyMenu={props.hasReply}
                    onSelectMessages={props.hasReply ? undefined : props.onSelectMessages}
                  />
                )}
              />
            </ReplyActions>
            <Each of={props.turn.failures ?? []} key={(row) => row.key}>
              {(row) => <TurnFailure text={row().text} />}
            </Each>
          </View>
        }
      >
        <UserBubble
          onHeight={measureHead}
          motionKey={
            props.turn.first.messageId
              ? sendMotionKey(rootId, sessionId, props.turn.first.messageId)
              : undefined
          }
        >
          <HistoryQuotes
            sessionId={sessionId}
            quotes={props.turn.quotes ?? []}
            onLocate={
              editingLayout()
                ? undefined
                : (quote) => props.onLocate({ quote, from: props.turn.first })
            }
          />
          <Each of={props.turn.bodies} key={(row) => row.key}>
            {(row) => (
              <UserMessageBody
                text={() => row().text}
                expanded={expandedUserMessages().has(props.turn.key)}
                onToggle={() => {
                  if (selection.busy()) return;
                  const message = selection.candidate(props.turn);
                  if (message && selection.selected(message)) selection.toggle(message);
                  toggleUserMessage(props.turn.key);
                }}
              >
                <MessageBody
                  sessions={specSessions}
                  onLink={onLink}
                  onShareFile={shareWorkspaceFile}
                  row={row()}
                  details={detailsAction(props.turn.key)}
                  selecting={editingLayout()}
                  onSelectMessages={props.onSelectMessages}
                  canQuote={canQuote()}
                  onQuote={quoteMessage}
                  onComment={canComment() ? commentMessage : undefined}
                />
              </UserMessageBody>
            )}
          </Each>
          <If when={props.turn.attachments}>
            {(attachmentRow) => (
              <HistoryAttachments
                items={attachmentRow().items}
                source={(_, attachmentIndex) => {
                  const fence = ctrl.historyFence();
                  if (fence) {
                    return {
                      kind: 'history',
                      through: fence.through ?? 0,
                      position: attachmentRow().position,
                      attachmentIndex,
                    };
                  }
                }}
                onPreview={openRemotePreview}
                thumbnails={
                  platform.os === 'ios'
                    ? {
                        visible: visibleRowKeys().has(props.turn.key),
                        inlineAttachment: attachmentPreview.inlineAttachment,
                      }
                    : undefined
                }
              />
            )}
          </If>
        </UserBubble>
      </If>
    );
  };

  const canBringBack = () => !!props.mainChat && side();
  const bringBackLabel = () => tr('Bring to Main Draft');

  const restarting = signal(false);
  const restartTarget = computed(() => {
    const live = ctrl.observation()?.session;
    if (!props.onBakaRestarted || !live || live.archived || live.id !== sessionId) return;
    const baka = scopedBakas().find((entry) => entry.host.rootId === rootId);
    if (baka?.outbox?.activeSessionId !== sessionId) return;
    return {
      rootId,
      hostName: baka.host.hostName,
      generation: baka.generation,
      sessionId,
      expectedRevision: live.revision,
    };
  });
  const restartId = () => 'restart-baka:' + JSON.stringify(restartTarget());
  const restartBaka = async (id: string) => {
    const target = restartTarget();
    if (!target || restarting() || id !== restartId()) return;
    const active = () => props.active() && !props.covered && generation() === target.generation;
    const current = () => active() && id === restartId();
    restarting.set(true);
    try {
      const { action } = await AlertDialog.show({
        title: tr('Start Baka over?'),
        description:
          target.hostName +
          '\n\n' +
          tr(
            'This opens a new Baka. The current Baka and its sub-conversations are archived. Its checklist and scheduled tasks are not carried over.',
          ),
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'restart', label: tr('Start over'), role: 'destructive' },
        ],
      });
      if (action !== 'restart' || !active()) return;
      if (!current()) return showToast(tr('Refresh and try again.'));
      const next = await restartHostBaka(target, current);
      if (active()) props.onBakaRestarted?.(next);
    } catch (cause) {
      if (props.active()) showToast(cause instanceof Error ? cause.message : String(cause));
    } finally {
      restarting.set(false);
    }
  };

  // NSH assigns new UIKit action IDs when this binding is replaced.
  const navigationMenu = computed(
    (): MenuButtonItem[] => {
      const count = ctrl.queuedMessages().length;
      const actions = runActions();
      const previewAction = computerAction();
      return [
        ...(!pending && platform.os === 'ios'
          ? [
              {
                id: 'new-chat',
                label: tr('New Chat'),
                icon: 'square.and.pencil',
                disabled: !hostOnline(),
              },
            ]
          : []),
        {
          id: 'search',
          label: tr('Search in Chat'),
          icon: 'magnifyingglass',
          disabled: dictation.active(),
        },
        ...(showChatFilesEntry({ isRoom: ctrl.isRoom(), isBaka: bakaChrome() }).menuItem
          ? [{ id: 'files', label: tr('Files & Changes'), icon: 'folder' }]
          : []),
        ...(previewAction ? [previewAction] : []),
        ...(!pending &&
        props.onOpenAutomations &&
        hasAgentEndpoint(activeHostInfo(rootId)) &&
        (!ctrl.isRoom() || ctrl.roomState())
          ? [
              {
                id: 'automations',
                label: ctrl.isRoom() ? tr('Scheduled messages') : tr('Automations'),
                icon: 'clock',
              },
            ]
          : []),
        ...(canSelect()
          ? [{ id: 'select-messages', label: tr('Select messages'), icon: 'checkmark.circle' }]
          : []),
        ...(isBaka() &&
        (platform.os === 'ios' || workGroups().total > 0 || !!hostBakaWorkError(rootId))
          ? [
              {
                id: 'baka-work',
                label:
                  workGroups().needsYou > 0
                    ? tr('{title} · {count} needs you', {
                        title: tr('Tasks'),
                        count: formatCount(workGroups().needsYou),
                      })
                    : tr('Tasks'),
                icon: 'checklist',
              },
            ]
          : []),
        ...(canAdoptChat()
          ? [
              {
                id: adoptActionId(),
                label: tr('Hand to Baka'),
                icon: 'arrow.turn.up.right',
                disabled: workActionBusy(),
              },
            ]
          : []),
        ...workMenu().items,
        ...(!isBaka() && familyAvailable()
          ? [
              {
                id: 'family',
                label: childrenCatalog.sessions()?.some((s) => s.activity === 'waiting')
                  ? tr('{title} · Waiting for your response', {
                      title: tr('Related conversations'),
                    })
                  : tr('Related conversations'),
                icon: 'point.3.connected.trianglepath.dotted',
              },
            ]
          : []),
        ...(homeTitle()
          ? [
              {
                id: 'move-to-conversations',
                label: tr('Move to Conversations'),
                icon: 'bubble.left',
                disabled: !hostOnline(),
              },
              { id: 'pin', label: tr('Pin'), icon: 'pin', disabled: !hostOnline() },
            ]
          : []),
        ...(canMove() ? [{ id: 'move-group', label: tr('Move to group'), icon: 'folder' }] : []),
        ...(ctrl.goal.showEntry()
          ? [
              {
                id: 'goal',
                label: ctrl.goal.hasRecord() ? tr('Goal Details…') : tr('New Goal…'),
                icon: 'scope',
              },
            ]
          : []),
        ...(canFork()
          ? [
              {
                id: 'fork',
                label: ctrl.forking() ? tr('Creating fork…') : tr('Fork conversation'),
                icon: 'arrow.triangle.branch',
                disabled: forkDisabled(),
              },
            ]
          : []),
        ...(canBranch()
          ? [{ id: 'sides', label: tr('All Side Questions'), icon: 'bubble.left.and.bubble.right' }]
          : []),
        ...(count
          ? [{ id: 'pending', label: tr('Queued Messages ({count})', { count }), icon: 'tray' }]
          : []),
        ...(actions && !actions.queue.disabled ? [actions.queue] : []),
        ...(thinkingAvailable() && keyboardFrame().height === 0
          ? [
              {
                id: 'thinking',
                label: tr('Thinking level'),
                icon: 'slider.horizontal.3',
                disabled: modelLocked(),
              },
            ]
          : []),
        ...(ctrl.isRoom()
          ? [
              { id: 'room-spaces', label: tr('Room spaces'), icon: 'square.grid.2x2' },
              {
                id: 'invite-room',
                label: tr('Invite to Room…'),
                icon: 'person.badge.plus',
                disabled: generation() === undefined || session().archived,
              },
              { id: 'usage', label: tr('Room info'), icon: 'info.circle' },
            ]
          : [
              { id: 'turns', label: tr('Turns'), icon: 'list.bullet' },
              { id: 'usage', label: tr('Usage & Details'), icon: 'chart.bar' },
            ]),
        {
          id: 'message-details',
          label: showMessageDetails() ? tr('Hide message details') : tr('Show message details'),
          icon: 'info.circle',
        },
        { id: 'refresh', label: tr('Refresh'), icon: 'arrow.clockwise' },
        ...(actions ? [actions.stop] : []),
        ...(restartTarget()
          ? [
              {
                id: restartId(),
                label: restarting() ? tr('Starting over…') : tr('Start Baka over'),
                icon: 'arrow.counterclockwise',
                destructive: true,
                disabled: restarting(),
              },
            ]
          : []),
      ];
    },
    { equals: (left, right) => JSON.stringify(left) === JSON.stringify(right) },
  );
  const selectNavigationAction = (id: string, zoomSource?: string) => {
    if (!props.active() || selection.active()) return;
    if (id === 'new-chat' && !props.pendingSide && hostOnline()) {
      inputRef?.blur();
      return props.onNewChat();
    }
    if (id === 'search') {
      if (dictation.active()) return;
      openedTranscript = true;
      inputRef?.blur();
      cancelJump();
      ctrl.cancelRoomJump();
      clearSections();
      pagingDrag = undefined;
      searching.set(true);
      return;
    }
    if ((id === 'move-to-conversations' || id === 'pin') && homeTitle()) {
      const item = { ...props.item, session: session() };
      const update = id === 'pin' ? togglePinSession(item) : moveToConversations(item);
      void update.then((changed) => {
        if (changed && props.active()) void ctrl.refreshAll();
      });
      return;
    }
    if (id === 'automations') {
      if (!props.active() || !hasAgentEndpoint(activeHostInfo(rootId))) return;
      const state = ctrl.roomState();
      if (ctrl.isRoom()) {
        if (!state) return;
        props.onOpenAutomations?.({
          rootId,
          sessionId,
          room: {
            id: sessionId,
            title: session().title,
            members: state.members
              .filter(
                (member) =>
                  !member.unavailable &&
                  !member.archived &&
                  !isHumanRoomMember(member) &&
                  roomMemberId(member) !== sessionId,
              )
              .map((member) => ({
                id: roomMemberId(member),
                name: memberName(member, members(), { includeGuestFallback: true }),
              })),
          },
        });
      } else
        props.onOpenAutomations?.(
          isBaka() ? { rootId } : { rootId, sessionId, sessionTitle: sessionTitle() },
        );
      return;
    }
    if (id === 'select-messages') return startSelecting();
    if (id.startsWith('restart-baka:')) return void restartBaka(id);
    if (id === 'baka-work') {
      if (
        isBaka() &&
        (platform.os === 'ios' || workGroups().total > 0 || !!hostBakaWorkError(rootId))
      )
        workSheetOpen.set(true);
      return;
    }
    if (id === adoptActionId()) {
      if (workActionBusy()) return;
      const epoch = generation();
      workActionBusy.set(true);
      void changeHostBakaWorkItem(
        rootId,
        { kind: 'adopt', rootId, sessionId, mode: 'delegated' },
        epoch,
      )
        .catch((cause) => showToast(cause instanceof Error ? cause.message : String(cause)))
        .finally(() => workActionBusy.set(false));
      return;
    }
    if (workMenu().lookup.has(id)) {
      const match = workMatch();
      const action = workMenu().lookup.get(id)!;
      if (!match || workActionBusy()) return;
      workActionBusy.set(true);
      void performBakaWorkAction(
        match.managerRootId,
        activeHostInfo(match.managerRootId)?.generation,
        action,
      ).finally(() => workActionBusy.set(false));
      return;
    }
    closeSearch();
    if (id.startsWith('child:')) {
      const child = childrenCatalog.sessions()?.find((s) => s.id === id.slice('child:'.length));
      if (familyAvailable() && child?.activity === 'working') {
        props.onFamily!({ kind: 'session', session: child }, zoomSource);
      }
      return;
    }
    switch (id) {
      case 'files':
        if (isBaka()) return;
        return openFiles();
      case computerAction()?.id:
        computer.set(computer() ? null : previewRun());
        return;
      case 'family':
        if (!isBaka() && familyAvailable()) familyOpen.set(true);
        return;
      case 'fork':
        return fork(null);
      case 'sides':
        return showAllSides();
      case 'pending':
        return openQueue();
      case 'thinking':
        return openThinking();
      case 'turns':
        closeThinking();
        tocOpen.set(true);
        return;
      case 'room-spaces':
        if (ctrl.isRoom()) roomSpace.openSpaces();
        return;
      case 'invite-room':
        if (ctrl.isRoom() && generation() !== undefined && !session().archived)
          openDetails('invites');
        return;
      case 'usage':
        return openDetails();
      case 'message-details':
        detailOverride.set(null);
        showMessageDetails.update((value) => !value);
        return;
      case 'move-group':
        if (canMove()) {
          inputRef?.blur();
          moving.set(generation() ?? null);
        }
        return;
      case 'goal':
        if (ctrl.goal.showEntry()) goalOpen.set(true);
        return;
      case 'refresh':
        void ctrl.refreshAll();
        void ctrl.goal.refresh();
        return;
      default:
        selectRunAction(id);
    }
  };
  const titleStatus = computed(() => {
    if (!hostOnline())
      return platform.os === 'ios' || props.bakaHome ? null : hostStatusText(rootId);
    if (props.bakaHome && (choices().length || inlineInteractions().length))
      return tr('Waiting for your response');
    const run = ctrl.runTarget();
    if (!run) return null;
    return ctrl.pendingInteractions().some(({ execution }) => execution.runId === run.runId)
      ? tr('Waiting for your response')
      : tr('Running');
  });
  const fitsTitleStatus = () =>
    windowSize().height >= windowSize().width &&
    (type.headline.lineHeight + type.caption.lineHeight) * fontScale() <= spacing.rowMinHeight;

  const barInsets = safeAreaInsets();
  const barWidth = () => windowSize().width - barInsets().left - barInsets().right;
  // Keep the member picker on compact bars, but put its counter in the menu.
  const compactMembers = () => barWidth() < 640;

  // NavPage reapplies platform props by object identity, even when only the title was read again.
  const nativeHeader = computed(() => ({
    zoomTransition: reduceMotion() ? undefined : props.zoomSource,
    headerLeftItems:
      props.bakaHome && !props.pendingSide && !selection.active()
        ? [chatsButton(props.onShowChats)]
        : undefined,
    headerRightItems:
      sideDraft || selection.active()
        ? []
        : [
            ...(props.bakaHome ? [pendingButton(props.bakaHome.pending)] : []),
            ...(ctrl.isRoom()
              ? [
                  {
                    key: 'info',
                    symbol: 'info.circle',
                    label: tr('Room info'),
                    onPress: () => openDetails(),
                  },
                ]
              : showChatFilesEntry({ isRoom: false, isBaka: bakaChrome() }).headerButton
                ? [
                    {
                      key: 'files',
                      symbol: 'folder',
                      label: tr('Files & Changes'),
                      onPress: openFiles,
                    },
                  ]
                : []),
            ...(workMembers().length > 1 && props.onFamily
              ? [
                  {
                    key: 'work-members',
                    symbol: 'person.2',
                    title: compactMembers() ? undefined : workMemberBadge(),
                    label: tr('Switch conversation') + ' · ' + workMemberBadge(),
                    menu: workMemberItems().map((entry) => ({
                      label:
                        entry.checked && compactMembers()
                          ? workMemberBadge() + ' · ' + entry.label
                          : entry.label,
                      checked: entry.checked,
                      disabled: entry.disabled,
                      onSelect: () => switchWorkMember(entry),
                    })),
                  },
                ]
              : []),
            ...(canBringBack()
              ? [
                  {
                    key: 'bring-main',
                    symbol: 'link',
                    label: bringBackLabel(),
                    onPress: () => void bringBack(),
                  },
                ]
              : []),
            {
              key: 'more',
              transitionId: 'chats-overflow',
              symbol: 'ellipsis.circle',
              label: tr('More'),
              menu: navigationMenu().map(({ id, label, icon, disabled, destructive }) => ({
                label,
                symbol: icon ?? undefined,
                disabled: Boolean(disabled),
                destructive,
                onSelect: () => selectNavigationAction(id),
              })),
            },
          ],
  }));
  const titleDetail = () => {
    if (dropHint() || !fitsTitleStatus()) return null;
    return (
      titleStatus() ||
      (platform.os === 'ios' && !pending && !ctrl.isRoom() && !bakaChrome() && !selection.active()
        ? subtitleLine()
        : null)
    );
  };
  const titleWidth = () => {
    // Reserve the back button, both margins and the trailing glass group before NSH measures text.
    const button = Math.min(62, 55 + Math.max(0, fontScale() - 1) * 32);
    const items = nativeHeader().headerRightItems;
    const counter = !compactMembers() && items.some((item) => item.key === 'work-members');
    const reserved = 2 * (spacing.pageX + 12) + (1 + items.length + Number(counter)) * button;
    return Math.max(44, Math.min(320, barWidth() - reserved));
  };
  const composerKeyScope = (focused: boolean) =>
    chatSearchKeyScope({
      unobstructed:
        chatUnobstructed() &&
        !computer() &&
        !dictation.active() &&
        !composing() &&
        !suggestions.visible(),
      covered: props.covered,
      room: ctrl.isRoom()
        ? { pluginSpaceActive: roomSpace.pluginSpaceActive(), spacesOpen: roomSpace.spacesOpen() }
        : undefined,
      focused,
    });
  const searchKeyScope = (focused: boolean) =>
    mentionChoices().length ? undefined : composerKeyScope(focused);
  effect(() => {
    if (props.pendingSide || searching()) return;
    const editing = suggestions.focused();
    const when = composerKeyScope(editing);
    if (!when) return;
    if (mentionChoices().length) {
      const current = mention();
      return keymap.bind('escape', () => dismissedMention.set(current), { when: 'always' });
    }
    cleanup(
      keymap.bind('mod+f', () => selectNavigationAction('search'), {
        when,
        title: tr('Search in Chat'),
      }),
    );
    cleanup(keymap.bind('escape', editing ? () => inputRef?.blur() : props.onBack, { when }));
    if (editing) return;
    const bind = (key: string, title: string, action: () => void) =>
      cleanup(keymap.bind(key, action, { when: 'notEditing', title }));
    bind('mod+j', tr('Message composer'), () => inputRef?.focus());
    bind('mod+n', tr('New Chat'), props.onNewChat);
    bind('mod+o', tr('Chats'), props.onShowChats);
    const step = props.onStepChat;
    bind('mod+shift+[', tr('Previous chat'), () => step(-1));
    bind('mod+shift+]', tr('Next chat'), () => step(1));
  });

  const headerActions = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center' }}>
      <If when={showChatFilesEntry({ isRoom: ctrl.isRoom(), isBaka: bakaChrome() }).menuItem}>
        <Button
          accessibilityLabel={tr('Files & Changes')}
          style={{
            minWidth: spacing.rowMinHeight,
            minHeight: spacing.rowMinHeight,
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onPress={openFiles}
        >
          <Icon name="folder" color={token('glass-accent')} size={20} />
        </Button>
      </If>
      <If when={workMembers().length > 1 && props.onFamily}>
        <MenuButton
          accessibilityLabel={tr('Switch conversation')}
          title={tr('Switch conversation')}
          items={workMemberItems().map(({ id, label, checked, disabled }) => ({
            id,
            label,
            checked,
            disabled,
          }))}
          onSelect={({ id }) =>
            switchWorkMember(workMemberItems().find((entry) => entry.id === id))
          }
        >
          <View
            style={{
              minWidth: spacing.rowMinHeight,
              minHeight: spacing.rowMinHeight,
              paddingHorizontal: 6,
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 4,
            }}
          >
            <Icon name="users" color={token('glass-accent')} size={17} />
            <Text
              style={{
                ...type.caption,
                fontVariant: ['tabular-nums'],
                color: token('glass-accent'),
              }}
            >
              {workMemberBadge()}
            </Text>
          </View>
        </MenuButton>
      </If>
      <If when={canBringBack()}>
        <Button
          accessibilityLabel={bringBackLabel()}
          style={{
            minWidth: spacing.rowMinHeight,
            minHeight: spacing.rowMinHeight,
            alignItems: 'center',
            justifyContent: 'center',
          }}
          onPress={() => void bringBack()}
        >
          <Icon name="link" color={token('glass-accent')} size={20} />
        </Button>
      </If>
      <MenuButton
        accessibilityLabel={tr('More')}
        items={navigationMenu()}
        onSelect={({ id }) => selectNavigationAction(id)}
      >
        <View
          style={{
            minWidth: spacing.rowMinHeight,
            minHeight: spacing.rowMinHeight,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="more" color={token('glass-accent')} size={22} />
        </View>
      </MenuButton>
    </View>
  );

  return (
    <NavPage
      style={{ flex: 1 }}
      title={headerTitle()}
      headerBackTitle={backTitle()}
      headerTitle={
        props.bakaHome && !dropHint() && !selection.active() ? (
          <BakaTitle
            feedback={props.bakaHome.feedback()}
            rightItems={nativeHeader().headerRightItems.length}
            avatarState={avatarState()}
            portrait={portrait()}
            rootId={rootId}
            choose={props.bakaHome.switchComputer}
            settings={props.bakaHome.settings}
            onOpenAutomations={(id) => props.onOpenAutomations?.({ rootId: id })}
            status={fitsTitleStatus() ? titleStatus() : null}
          />
        ) : titleDetail() ? (
          <View
            accessible
            role="header"
            accessibilityLabel={headerTitle() + ' · ' + titleDetail()}
            style={{
              width: platform.os === 'ios' ? titleWidth() : undefined,
              flexShrink: 1,
              minWidth: 0,
            }}
          >
            <Text
              style={{
                ...type.headline,
                color: token('glass-foreground'),
                textAlign: 'center',
                numberOfLines: 1,
                textOverflow: 'ellipsis',
              }}
            >
              {headerTitle()}
            </Text>
            <Text
              style={{
                ...type.caption,
                color: token('glass-muted'),
                textAlign: 'center',
                numberOfLines: 1,
                textOverflow: 'ellipsis-middle',
              }}
            >
              {titleDetail()}
            </Text>
          </View>
        ) : undefined
      }
      headerBackVisible={!selection.active() && !sideDraft?.busy()}
      popOnBack={!selection.active() && !sideDraft?.busy()}
      onBackPress={selection.active() ? selection.cancel : undefined}
      headerVisible={!roomSpace.pluginSpaceActive()}
      statusBar={roomSpace.fullscreen() ? { hidden: true } : undefined}
      animation={props.bakaHome ? 'none' : undefined}
      hidesBottomBarWhenPushed
      headerTransparent={useLiquidGlass()}
      headerBackgroundOnScroll={useLiquidGlass()}
      headerShadowVisible={false}
      ios={nativeHeader()}
      headerRight={sideDraft || selection.active() ? undefined : headerActions()}
      header={
        <ScreenHeader
          compact
          title={headerTitle()}
          backLabel={sideDraft ? tr('Cancel') : props.backToChat ? tr('Back') : tr('Chats')}
          onBack={
            selection.active() ? selection.cancel : sideDraft?.busy() ? undefined : props.onBack
          }
          trailing={sideDraft || selection.active() ? undefined : headerActions()}
        />
      }
    >
      <ChatContent />
    </NavPage>
  );

  function ChatContent() {
    // The page scope includes a transparent UIKit bar, but not the in-flow fallback header.
    const insets = safeAreaInsets();
    const arrival = props.bakaHome?.feedback();
    const transcriptOpacity =
      !props.item.localId &&
      arrival &&
      (connecting(arrival) || arrival === 'confirmed') &&
      !reduceMotion()
        ? createAnimatedValue(0)
        : undefined;
    if (transcriptOpacity) {
      void transcriptOpacity.timing(1, { duration: motion.connectionFade, easing: 'easeOut' });
      cleanup(() => transcriptOpacity.stop());
    }
    const composerLayout = signal<{ compact: boolean; height: number } | undefined>(undefined);
    const selectedPin = signal<ContextPin['id']>();
    const contextPins = computed(() => {
      const items: ContextPin[] = [];
      let working = 0;
      if (pending || ctrl.forking()) return { items, working };
      const groups = workGroups();
      const workPin: ContextPin | undefined =
        platform.os === 'ios' && isBaka() && groups.activeCount && groups.leadItem
          ? {
              id: 'baka-work',
              title: tr('Tasks'),
              work: {
                label: groups.needsYou
                  ? tr('{count} needs you', { count: formatCount(groups.needsYou) })
                  : tr('{count} in progress', { count: formatCount(groups.inProgress) }),
                needsYou: groups.needsYou > 0,
              },
              detail: groups.leadItem.title,
              subtitle: hostName(),
            }
          : undefined;
      if (workPin && groups.needsYou) items.push(workPin);
      const goal = ctrl.goal.current();
      if (goal && !goal.dismissed) {
        items.push({
          id: 'goal',
          subtitle: subtitleLine(),
          title: goalStatus(goal.status),
          detail: goal.objective,
        });
      }
      if (workPin && !groups.needsYou) items.push(workPin);
      // Keep the source card mounted beneath a pushed chat while its catalog watch is paused.
      const children =
        !props.bakaHome &&
        supportsFamily() &&
        !childrenCatalog.error() &&
        childrenCatalog.sessions();
      if (children && children.length) {
        let waiting = 0;
        const running: AgentSession[] = [];
        for (const child of children) {
          if (child.activity === 'waiting') waiting++;
          if (child.activity === 'working') running.push(child);
        }
        working = running.length;
        if (waiting || working)
          items.push({
            id: 'family',
            subtitle: subtitleLine(),
            zoomSource: familySource,
            title: tr('Subagents'),
            detail: [
              waiting && tr('{count} waiting', { count: waiting }),
              working && tr('{count} running', { count: working }),
            ]
              .filter(Boolean)
              .join(' · '),
          });
        for (const [index, child] of running.entries()) {
          items.push({
            id: `child:${child.id}`,
            subtitle: subtitleLine(),
            zoomSource: familySource,
            title: tr('Running') + ' · ' + formatCount(index + 1) + '/' + formatCount(working),
            detail: child.title,
          });
        }
      }
      const sides = canBranch() && !sideCatalog.error() && sideCatalog.sessions();
      if (sides && sides.length) {
        items.push({
          id: 'sides',
          subtitle: subtitleLine(),
          zoomSource: sidesSource,
          title: tr('Side questions ({count})', { count: sides.length }),
          detail: sides[0].title,
        });
      }
      return { items, working };
    });
    const resolvedPin = computed(() => {
      const id = selectedPin();
      if (!id) return undefined;
      const { items } = contextPins();
      if (!id.startsWith('child:'))
        return id === 'baka-work' && !items.some((pin) => pin.id === id) ? undefined : id;
      if (items.some((pin) => pin.id === id)) return id;
      return items.some((pin) => pin.id === 'family') ? 'family' : undefined;
    });
    effect(() => {
      const id = resolvedPin();
      if (id !== selectedPin()) selectedPin.set(id);
    });
    const contextPage = () =>
      Math.max(
        0,
        contextPins().items.findIndex((pin) => pin.id === resolvedPin()),
      );
    const contextSource = (id: ContextPin['id']) => {
      if (!showContext() || tuckedPin() || dropHint()) return;
      const pin = contextPins().items[contextPage()];
      return pin?.id === id ? pin.zoomSource : undefined;
    };
    const openContextSide = (session: AgentSession) => openSide(session, contextSource('sides'));
    const folded = signal(false);
    const pillHeight = signal(26);
    const glassHeader = () => useLiquidGlass() && !ctrl.isRoom() && !pending;
    const showLatest = () => !ctrl.roomWindow() && awaySince() !== null;
    const tuckedPin = () => {
      if (!glassHeader() || !showLatest() || dropHint()) return false;
      const id = contextPins().items[contextPage()]?.id;
      return id === 'baka-work' || id === 'goal';
    };
    const headerEdge = () =>
      showContext() && !tuckedPin() && !dropHint() && contextPins().items.length
        ? transcriptLayout().overlayTop + contextPageHeight(folded())
        : insets().top;
    const titleOwnsContext = () => !contextPins().items.length && !titleStatus() && !!titleDetail();
    const contextHeight = () =>
      titleOwnsContext()
        ? 0
        : contextPins().items.length
          ? contextPageHeight(false) + 2 * spacing.hairline
          : pillHeight();
    const transcriptGap = 16;
    // Keep each wake virtualized. Only the space before a wake belongs to
    // the group; the header and ordinary messages retain the transcript gap.
    const listGap = () => (isBaka() && turns().length > 0 ? 0 : transcriptGap);
    const keyboardHeight = () => keyboardFrame().height;
    // The keyboard frame already covers the home indicator; the page's safe area doesn't change.
    const bottomInset = () => keyboardHeight() || insets().bottom;

    effect(() => {
      if (!props.active() || !showContext()) reading.end();
    });
    const foldedStatus = () =>
      folded() && !ctrl.forking() && !fitsTitleStatus() ? titleStatus() : null;
    const pageHeight = signal(windowSize().height);
    effect(() => availableHeight.set(pageHeight() - insets().top - bottomInset()));
    const left = () => Math.max(spacing.pageX, insets().left);
    const right = () => Math.max(spacing.pageX, insets().right);
    effect(() => {
      left();
      right();
      clearSections();
    });
    const queueCount = () => ctrl.queuedMessages().length;
    const pendingDockLabel = () =>
      queueCount() ? tr('Queued Messages ({count})', { count: queueCount() }) : tr('Pending');
    const unreadWorker = computed(() => {
      const page = baka();
      if (!page || !isBaka() || !ctrl.historyLoaded()) return;
      const target = pendingWorkerReply(page.generation, page.outbox);
      if (target && !visibleRows().some(({ key }) => key === target.workerKey)) return target;
    });
    const workerCount = (target: NonNullable<ReturnType<typeof pendingWorkerReply>>) =>
      formatCount(target.count) + (target.partial ? '+' : '');
    const workerJump = () =>
      !compact() && !showPending() && !ctrl.roomWindow() ? unreadWorker() : undefined;
    const newMessages = computed(() => {
      const through = awaySince();
      if (through === null) return 0;
      let count = 0;
      const rows = transcript();
      for (let i = rows.length - 1; i >= 0; i--) {
        const row = rows[i];
        if (row.kind === 'room') {
          if (row.message.sequence <= through) break;
          if (row.message.author.kind !== 'human' && row.message.deletedAt == null) count++;
        } else {
          const position = row.bodies.at(-1)?.first.position;
          if (!position) continue;
          if (position.kind !== 'live' || position.sequence <= through) break;
          if (row.role === 'assistant') count++;
        }
      }
      return count;
    });
    const latestControl = computed(() => {
      if (compact() || !showLatest() || showPending()) return 'absent';
      return newMessages() ? 'unread' : 'arrow';
    });
    const showJumps = () =>
      !searching() &&
      !selection.active() &&
      (quoteJump() ||
        sectionOrigin() ||
        sections() ||
        workerJump() ||
        latestControl() !== 'absent') &&
      !suggestions.visible();
    const latestLabel = () =>
      newMessages()
        ? tr('Scroll to latest') + ' · ' + tr('New messages: {count}', { count: newMessages() })
        : tr('Scroll to latest');
    const jumpToLatest = () => scrollToBottom(!reduceMotion());
    effect(() => {
      if (!searchKeyScope(false) || searching() || !showLatest()) return;
      return keymap.bind('mod+l', jumpToLatest, {
        when: 'notEditing',
        title: tr('Scroll to latest'),
      });
    });

    const showRoomPins = () =>
      !searching() && !compact() && !ctrl.roomWindow() && roomPins().length > 0;
    const transcriptLayout = computed(() =>
      transcriptInsets({
        safeTop: insets().top,
        contextHeight: contextHeight(),
        searchHeight: searching() ? searchHeight() : undefined,
        roomHeader:
          !!homeTitle() ||
          ctrl.jumping() ||
          !!ctrl.roomWindow() ||
          showRoomPins() ||
          (ctrl.isRoom() && roomSpace.escapedFromPlugin()),
      }),
    );
    // Reclaim the reading viewport, never the list's start padding or scroll anchor.
    const transcriptTop = () =>
      tuckedPin() && showContext() && transcriptLayout().headerTop === null
        ? transcriptLayout().listTop - contextHeight()
        : transcriptLayout().listTop;
    const openingPages = createOpeningPages();
    const atOpeningTail = () =>
      inlineAvailable() &&
      !props.covered &&
      !ctrl.isRoom() &&
      hostOnline() &&
      followLatest() &&
      awaySince() === null &&
      !quoteJump() &&
      !sectionOrigin();
    effect(() => {
      if (platform.os !== 'ios' || !atOpeningTail()) return;
      const connection = liveFence()?.generation;
      if (connection == null || ctrl.loading() || ctrl.error() || !hasMoreBefore()) return;
      if (
        loadingEarlier() ||
        ctrl.earlierFailed() ||
        bakaEarlierFailed() ||
        (isBaka() && baka()?.generation !== connection)
      )
        return;
      const signal = openingPages.next(connection, turns());
      if (!signal) return;
      void untracked(() =>
        ctrl.loadEarlier(false, { signal, seek: { reached: () => true, current: atOpeningTail } }),
      );
    });

    const firstUnread = signal<string>();
    const roomForeground = () =>
      props.active() && lifecycle() === 'active' && !isPairingModalOpen();
    effect(() => {
      if (!ctrl.isRoom()) {
        if (!openedTranscript && ctrl.historyLoaded()) scrollToBottom(false);
        return;
      }
      if (openedTranscript || !props.active() || !ctrl.historyLoaded()) return;
      const connection = generation();
      if (connection === undefined) return;
      let live = true;
      const current = () => live && generation() === connection && props.active();
      const placement = roomPlacement(
        () => current() && !openedTranscript && !ctrl.roomWindow(),
        roomForeground,
      );
      cleanup(() => {
        live = false;
        placement.resume();
      });
      effect(placement.resume);
      void untracked(async () => {
        const plan = await ctrl.beginRoomVisit(connection, placement).catch((cause) => {
          if (current()) console.warn('Could not locate the Room read position', cause);
        });
        if (!current()) return;
        if (plan && plan.kind !== 'none') firstUnread.set(plan.target);
        const place = () => {
          if (plan?.kind === 'place') {
            if (plan.window) ctrl.setRoomWindow(plan.window);
            const destination = roomVisitDestination(transcript(), plan.target);
            const list = transcriptRef();
            if (destination.kind === 'message' && list) {
              openedTranscript = true;
              // A clamped jump may emit no scroll event. Let the list apply its end threshold.
              followLatest.set(plan.window === null);
              list.scrollToIndex({
                index: destination.index,
                viewOffset: transcriptTop() + 80,
                animated: false,
              });
              return;
            }
            firstUnread.set(undefined);
          }
          if (ctrl.historyLoaded()) scrollToBottom(false);
        };
        placement.schedule(() => untracked(place));
      });
    });

    let lastBakaRead: { generation: number; through: number } | undefined;
    effect(() => {
      if (!inlineAvailable() || props.covered || !isBaka() || !ctrl.historyLoaded()) return;
      const page = baka();
      if (!page || liveFence()?.generation !== page.generation) return;
      const rows = displayRows();
      const through = visibleBakaRead(
        page.generation,
        sessionId,
        page.outbox,
        visibleRows().filter(({ key, index }) => rows[index]?.key === key),
      );
      if (
        !through ||
        (lastBakaRead?.generation === page.generation && lastBakaRead.through >= through)
      )
        return;
      const request = { generation: page.generation, through };
      lastBakaRead = request;
      void untracked(() => markHostBakaRead({ rootId, sessionId, ...request })).catch((cause) => {
        if (lastBakaRead === request) lastBakaRead = undefined;
        console.warn('Could not mark Baka as read', cause);
      });
    });

    let lastRead: { generation: number; messageId: string } | undefined;
    effect(() => {
      if (
        !inlineAvailable() ||
        props.covered ||
        ctrl.roomWindow() ||
        !followLatest() ||
        awaySince() !== null ||
        visibleRows().at(-1)?.index !== displayRows().length - 1 ||
        visibleRows().at(-1)?.key !== displayRows().at(-1)?.key
      )
        return;
      const fence = liveFence();
      const observed = ctrl.observation();
      if (!observed || fence?.through == null || observed.session.id !== sessionId) return;
      const { session } = observed;
      // Observe and history race. Never acknowledge a newer tail than the one loaded.
      const messageId = ctrl.isRoom()
        ? ctrl.roomMessages().at(-1)?.id
        : observed.through <= fence.through && session.hasUnread
          ? session.tailMessageId
          : null;
      if (
        !messageId ||
        messageId === session.lastReadMessageId ||
        (lastRead?.generation === fence.generation && lastRead.messageId === messageId)
      )
        return;
      const request = { generation: fence.generation, messageId };
      lastRead = request;
      void untracked(() => markSessionRead(rootId, fence.generation, sessionId, messageId)).catch(
        (cause) => {
          if (lastRead === request) lastRead = undefined;
          console.warn('Could not mark conversation as read', cause);
        },
      );
    });

    const jumpToIndex = (index: number, animated = !reduceMotion(), depth = 0) => {
      followLatest.set(false);
      transcriptRef()?.scrollToIndex({ index, viewOffset: transcriptTop() - depth, animated });
    };
    const jumpTo = async (key: string, page = false) => {
      if (ctrl.isRoom()) openedTranscript = true;
      closeSearch();
      detailsOpen.set(null);
      tocOpen.set(false);
      pagingDrag = undefined;
      const find = () => displayRows().findIndex((item) => item.key === key);
      let index = page ? -1 : find();
      const replace = index < 0;
      if (replace) {
        if (!ctrl.isRoom() || !(await ctrl.openRoomWindow(key))) return;
        index = find();
      }
      if (index < 0 || !props.active()) return;
      jumpToIndex(index, !replace && !reduceMotion());
    };
    const highlighted = signal<string>();
    let highlightTimer: ReturnType<typeof setTimeout> | undefined;
    const clearHighlight = () => {
      clearTimeout(highlightTimer);
      highlighted.set(undefined);
      focusPassage.set(undefined);
    };
    cleanup(() => {
      cancelJump();
      clearHighlight();
    });
    effect(() => {
      const jump = quoteJump();
      if (!jump) return;
      if (
        !props.active() ||
        (jump.kind === 'seeking' &&
          (generation() !== jump.generation ||
            (jump.draftId != null && !quotes().some(({ id }) => id === jump.draftId))))
      )
        cancelJump();
    });
    const locateQuote = async (
      target:
        | DraftQuote
        | SentTarget
        | { turnId: string; workerKey: string }
        | { requestId: string },
    ) => {
      const list = transcriptRef();
      if (!props.active() || !list || quoteJump()?.kind === 'seeking') return;
      const unavailable = () => showToast(tr('Source unavailable'));
      const draft = 'reference' in target ? target : undefined;
      const anchor = draft?.anchor;
      let matches: (row: AgentHistoryChunk) => boolean;
      let findSource: () => number;
      let publication: string | undefined;
      if ('workerKey' in target) {
        matches = (row) => row.position.kind === 'live' && row.turnId === target.turnId;
        findSource = () =>
          displayRows().findLastIndex(
            (row) => row.kind === 'agent' && row.key === target.workerKey,
          );
      } else if ('requestId' in target) {
        matches = (row) =>
          row.position.kind === 'live' && row.role === 'user' && row.messageId === target.requestId;
        findSource = () =>
          displayRows().findLastIndex(
            (row) => row.kind === 'agent' && row.role === 'user' && matches(row.first),
          );
      } else {
        const quote: SentQuote =
          'quote' in target
            ? target.quote
            : {
                text: target.reference.text,
                sourceMessageId: target.reference.sourceMessageId,
                sourceTurnId: target.reference.sourceTurnId,
                sourceSessionId: target.reference.source?.sessionId,
                truncated: !!target.reference.source?.truncated,
              };
        publication = quote.sourceMessageId?.startsWith('baka/')
          ? quote.sourceMessageId
          : undefined;
        if (quote.sourceSessionId != null && quote.sourceSessionId !== sessionId)
          return unavailable();
        const before = (row: AgentHistoryChunk) =>
          !('from' in target) || compareHistoryRows(row, target.from) < 0;
        if (publication) {
          matches = (row) =>
            row.position.kind === 'live' &&
            (!quote.sourceTurnId || row.turnId === quote.sourceTurnId) &&
            before(row);
        } else if (anchor) {
          const address = historyAddressKey(anchor.position);
          matches = (row) =>
            row.offset === 0 &&
            compareHistoryRows(row, anchor) === 0 &&
            historyAddressKey(row.position) === address;
        } else {
          const source = sentQuoteSource(quote, sessionId);
          if (!source) return unavailable();
          matches = (row) => source(row) && before(row);
        }
        findSource = () => quoteTurnIndex(displayRows(), matches, publication);
      }
      closeSearch();
      clearHighlight();
      const pending = { kind: 'seeking', draftId: draft?.id, generation: generation() } as const;
      const current = () =>
        quoteJump() === pending &&
        generation() === pending.generation &&
        props.active() &&
        transcriptRef() === list;
      const keepOrigin = !!sectionOrigin() || showLatest();
      pagingDrag = undefined;
      composerSheet.set(null);
      sectionRequest++;
      quoteJump.set(pending);
      openingPages.preempt();
      try {
        const rows = displayRows();
        const position = keepOrigin ? await list.measureScrollPosition() : null;
        if (!current()) return;
        const origin = position && rows[position.index];
        if (
          keepOrigin &&
          (!position || !origin || origin.key !== displayRows()[position.index]?.key)
        )
          return unavailable();

        // Older pages can extend the first turn above its existing text.
        const headHeight =
          origin &&
          origin.key === turns()[0]?.key &&
          hasMoreBefore() &&
          headSize?.key === origin.key
            ? headSize.height
            : undefined;
        const reached = (row: AgentHistoryChunk) => {
          if (!anchor) return matches(row);
          const order = compareHistoryRows(row, anchor);
          return order < 0 || (order === 0 && row.offset === 0);
        };
        const head = ctrl.chunks()[0];
        let index = findSource();
        const turnLoaded = index < 0 && publication && turns().some(({ first }) => matches(first));
        if (index < 0 && !turnLoaded && head && hasMoreBefore() && !reached(head)) {
          if (ctrl.loadingEarlier() || ctrl.loading()) return unavailable();
          const loaded = await ctrl.loadEarlier(ctrl.earlierFailed(), {
            seek: { reached, current },
          });
          if (!loaded || !current()) return;
          const ready = await list.measureScrollPosition();
          if (!current()) return;
          if (!ready) return unavailable();
          index = findSource();
        }
        while (index < 0 && publication && bakaLoad && !bakaEarlierFailed()) {
          const page = bakaLoad;
          await page;
          if (!current()) return;
          const ready = await list.measureScrollPosition();
          if (!current()) return;
          if (!ready) return unavailable();
          index = findSource();
          if (page === bakaLoad) break;
        }
        if (index < 0) return unavailable();
        list.scrollToIndex({ index, viewOffset: transcriptTop(), animated: !reduceMotion() });
        highlighted.set(displayRows()[index].key);
        if (platform.os === 'ios') {
          if (draft) focusPassage.set({ kind: 'draft', id: draft.id });
          else if ('quote' in target) {
            const { quote } = target;
            const sourceKey = resolvePassage()(quote, sessionId);
            if (sourceKey) focusPassage.set({ kind: 'history', sourceKey, text: quote.text });
          }
        }
        highlightTimer = setTimeout(clearHighlight, 1800);
        // Let onScroll detach when the jump actually moves away from the tail.
        if (!origin || !position) return;
        const fromEnd = headHeight !== undefined;
        quoteJump.set({
          kind: 'position',
          key: quoteReturnKey(origin),
          fromEnd,
          offset: fromEnd ? position.offset - headHeight : position.offset,
        });
      } catch (cause) {
        if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
      } finally {
        if (quoteJump() === pending) cancelJump();
      }
    };
    const returnFromQuote = () => {
      clearHighlight();
      const jump = quoteJump();
      cancelJump();
      if (!jump || jump.kind === 'seeking') return;
      const index = displayRows().findIndex((row) => quoteReturnKey(row) === jump.key);
      const list = transcriptRef();
      if (index < 0 || !list) return showToast(tr('Source unavailable'));
      followLatest.set(!ctrl.loadingEarlier());
      list.scrollToIndex({
        index,
        viewPosition: jump.fromEnd ? 1 : 0,
        viewOffset: -jump.offset - (jump.fromEnd ? pageHeight() : 0),
        animated: !reduceMotion(),
      });
    };

    const sections = () =>
      !quoteJump() && showContext() && !ctrl.loadingEarlier() ? outline() : undefined;
    const visitSection = async (id: string) => {
      const target = sections();
      if (!target) return;
      const list = transcriptRef();
      const heading = target.headings.find((h) => target.key + ':' + h.blockIndex === id);
      if (!list || !heading || !props.active()) return;
      const request = ++sectionRequest;
      const current = () =>
        request === sectionRequest && props.active() && transcriptRef() === list;
      const unavailable = () => showToast(tr('Source unavailable'));
      try {
        const [viewport, row, body, y] = await Promise.all([
          list.measure(),
          target.row.measure(),
          target.view.node.measure(),
          target.view.headingOffset(heading.blockIndex),
        ]);
        if (!current() || sections() !== target) return;
        const index = outlineTurnIndex(turns(), target.key);
        if (index < 0 || !viewport || !row || !body || y === null) return unavailable();
        pagingDrag = undefined;
        followLatest.set(true);
        if (sectionOrigin()?.key !== target.key)
          sectionOrigin.set({
            key: target.key,
            viewOffset: row.pagePosition.y - viewport.pagePosition.y,
          });
        const depth = body.pagePosition.y - row.pagePosition.y + y;
        list.scrollToIndex({
          index,
          viewOffset: transcriptTop() - depth,
          animated: !reduceMotion(),
        });
      } catch (cause) {
        if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
      }
    };
    const returnFromSection = () => {
      const origin = sectionOrigin();
      const list = transcriptRef();
      clearSections();
      if (!origin || !list) return;
      const index = outlineTurnIndex(turns(), origin.key);
      if (index < 0) return showToast(tr('Source unavailable'));
      followLatest.set(!ctrl.loadingEarlier());
      list.scrollToIndex({ index, viewOffset: origin.viewOffset, animated: !reduceMotion() });
    };

    const narrow = () =>
      mainDraft() &&
      (largePhoneText() || windowSize().width - insets().left - insets().right < 640);
    const accessoryPadding = (inset: number) => Math.max(4, inset);
    // Reserve the gap between Changes and Dismiss, plus one slot for More.
    const shortcutBudget = () =>
      windowSize().width -
      accessoryPadding(insets().left) -
      accessoryPadding(insets().right) -
      8 -
      (canPickThinking() ? 4 : 3) * 44;
    const usageWidth = () => {
      if (!mainDraft() || !hostOnline()) return 0;
      if (usageWindow())
        return Math.min(
          usagePillWidth(fontScale()),
          Math.max(usagePillWidth(1), shortcutBudget() - 44),
        );
      const metrics = contextMetrics();
      return metrics && contextRatio(metrics) != null ? 44 : 0;
    };
    const shortcutSlots = () =>
      largePhoneText() ? 0 : Math.floor((shortcutBudget() - usageWidth()) / 44);
    const iconOnlyAccessory = () =>
      narrow() || fontScale() >= 2 || windowSize().width - left() - right() < 320;
    const suggestionHeight = () =>
      Math.max(
        44,
        Math.min(
          144,
          availableHeight() -
            inputLimit() -
            Math.max(100, 48 + type.body.lineHeight * fontScale() * 2),
        ),
      );
    const shortcut = (label: string, marker?: '@' | '$' | '/') => (
      <Button
        accessibilityLabel={label}
        testID={'chat-keyboard-' + (marker ?? 'history')}
        disabled={
          marker ? !suggestions.canTrigger() : !suggestions.canRecall() || !history().length
        }
        onPress={() => (marker ? suggestions.trigger(marker) : suggestions.history())}
        style={{ width: 44, height: 44, alignItems: 'center', justifyContent: 'center' }}
      >
        <If when={marker} else={<Icon name="clock" size={19} color={token('glass-foreground')} />}>
          <Text style={{ ...type.headline, color: token('glass-foreground') }}>{marker}</Text>
        </If>
      </Button>
    );
    const inlineDock = () =>
      !sideDraft && !pendingSheet() && (hasDeliveryDock() || (!compact() && hasQueueDock()));
    const inputMaxHeight = () => {
      if (!compact()) return inputLimit();
      const remaining =
        availableHeight() -
        transcriptReserve() -
        (inlineDock() && hasDeliveryDock() ? pendingDockLimits.compactDelivery : 0);
      return Math.max(composerInputHeight(), Math.min(inputLimit(), remaining));
    };
    const shortSteerPlaceholder = () =>
      !sideDraft &&
      isRunning() &&
      (compact() || (narrow() && inputMaxHeight() < type.body.lineHeight * fontScale() * 2 + 8));
    const bottomGap = () => (compact() ? 6 : 8);
    const composerMinHeight = () => Math.max(48, composerInputHeight() + 12);
    const composerHeight = () => {
      const measured = composerLayout();
      if (measured?.compact === compact()) return measured.height;
      return compact() ? composerMinHeight() + bottomGap() : 92;
    };
    const focusedQuestion = signal<symbol>();
    let blurFrame: number | undefined;
    const changeQuestionFocus = (field: symbol, focused: boolean) => {
      if (!focused && untracked(focusedQuestion) !== field) return;
      if (blurFrame !== undefined) cancelAnimationFrame(blurFrame);
      blurFrame = undefined;
      if (focused) focusedQuestion.set(field);
      else {
        // UIKit may blur the old input before focusing its replacement.
        blurFrame = requestAnimationFrame(() => {
          blurFrame = undefined;
          focusedQuestion.set(undefined);
        });
      }
    };
    cleanup(() => {
      if (blurFrame !== undefined) cancelAnimationFrame(blurFrame);
    });
    const hideComposer = () =>
      (focusedQuestion() && keyboardHeight() > 0) ||
      (searching() &&
        pageHeight() - bottomInset() - transcriptTop() - composerHeight() < spacing.rowMinHeight);
    const transcriptBottom = () => (hideComposer() ? 0 : composerHeight()) + bottomInset();
    let transcriptOffset = 0;
    const strokeInsets = computed(() => ({ top: transcriptTop(), bottom: transcriptBottom() }));
    effect(() => {
      strokeInsets();
      untracked(() => stroke?.layout());
    });
    cleanup(endStroke);
    const captureStroke = ({ touches, changedTouches, timestamp }: GestureResponderEvent) => {
      if (touches.length === 1) {
        endStroke();
        firstDown = timestamp;
        return false;
      }
      if (
        touches.length !== 2 ||
        (changedTouches.length !== 2 && (firstDown === undefined || timestamp - firstDown > 180))
      )
        return false;
      firstDown = undefined;
      const ref = transcriptRef();
      if (!ref || !canStroke() || !visibleRange() || turns().length < 2) return false;
      stroke = scrollingSelectionStroke(
        touches,
        windowSize().width,
        scrollViewport(ref, () => transcriptOffset, strokeInsets),
        () => Array.from(messageRows, ([key, view]) => ({ key, view })),
        canStroke,
        applyStroke,
      );
      return !!stroke;
    };
    // List keeps a gap even before its empty footer slot. Reuse that space on short pages.
    const tailGap = () =>
      compact() && !hasLivePreview() && !hasInteractions() ? 4 - transcriptGap : 8;
    const leadingButton = () =>
      ({
        ...glassSurfaceStyle(22, { interactive: true }),
        width: 44,
        height: 44,
        marginBottom: 2,
        alignItems: 'center',
        justifyContent: 'center',
      }) as const;
    const composerItems = (): MenuButtonItem[] => {
      const items = attachments ? attachmentPickerItems(attachments) : [];
      if (scanTextAvailable())
        items.push({
          id: 'scanText',
          label: tr('Scan Text'),
          icon: 'text.viewfinder',
          disabled: !composerAvailable() || !canScanText(),
        });
      if (!props.bakaHome && canReconnect() && primaryAction().kind !== 'reconnect')
        items.unshift({ id: 'reconnect', label: tr('Reconnect'), icon: 'arrow.clockwise' });
      if (hasChatSettings())
        items.push({
          id: 'templates',
          label: tr('Prompt templates'),
          icon: 'text.badge.plus',
          disabled: !composerAvailable() || pickerBlocked(),
        });
      if (!sideDraft && !ctrl.isRoom()) {
        if (primaryAction().kind !== 'dictate')
          items.push({
            id: 'dictate',
            label: tr('Dictate message'),
            icon: 'mic',
            disabled: composing() || ctrl.sending(),
          });
        items.push({
          id: 'commands',
          label: tr('Commands'),
          icon: 'command',
          disabled: !suggestions.canTrigger(),
        });
      }
      if (!compact()) return items;
      return [
        ...items,
        ...(attachmentCount()
          ? [
              {
                id: 'attachments',
                label: attachmentLabel(),
                icon: attachmentFailed() ? 'exclamationmark.triangle' : 'paperclip',
              },
            ]
          : []),
        ...(hasReferences() ? [{ id: 'quotes', label: tr('Quote'), icon: 'quote.bubble' }] : []),
        ...(!sideDraft && hasQueueDock()
          ? [{ id: 'pending', label: pendingDockLabel(), icon: 'tray' }]
          : []),
        ...(showLatest() ? [{ id: 'latest', label: latestLabel(), icon: 'arrow.down' }] : []),
      ];
    };
    const references = computed(() => [...quotes(), ...links()]);
    type Reference = ReturnType<typeof references>[number];
    const selectedReference = signal<Reference['id']>();
    let previous: readonly Reference[] = [];
    effect(() => {
      const items = references();
      const ids = new Set(previous.map((item) => item.id));
      const appended = items.findLast((item) => !ids.has(item.id));
      selectedReference.update((id) => {
        if (appended) return appended.id;
        const index = previous.findIndex((item) => item.id === id);
        return (
          items.find((item) => item.id === id)?.id ?? items[Math.min(index, items.length - 1)]?.id
        );
      });
      previous = items;
      if (!items.length && composerSheet() === 'quotes') composerSheet.set(null);
    });
    const quoteStrip = (sheet: boolean) => (
      <DraftQuoteStrip
        items={references()}
        sheet={sheet}
        selected={selectedReference()}
        onSelect={(id) => selectedReference.set(id)}
        onShowAll={() => {
          closeSearch();
          composerSheet.set('quotes');
        }}
        onLocate={mainDraft() && !side() ? locateQuote : undefined}
        disabled={sideDraft?.busy()}
        requireQuote={pending?.request.source.kind === 'tray'}
        onClearQuotes={() =>
          sideDraft ? sideDraft.quotes.set([]) : clearDraftQuotes(rootId, sessionId)
        }
        onEditQuote={
          !ctrl.isRoom()
            ? (quote) => {
                const current = quotes().find((item) => item.id === quote.id);
                if (!current) return;
                quoteNote.set({ kind: 'edit', quote: current });
              }
            : undefined
        }
        onRemoveQuote={(id) =>
          sideDraft
            ? sideDraft.quotes.update((items) => items.filter((item) => item.id !== id))
            : removeDraftQuote(rootId, sessionId, id)
        }
        onRemoveLink={(id) => removeDraftLink(rootId, sessionId, id)}
        onAskSide={
          hostOnline() && canAskFromTray()
            ? () => {
                composerSheet.set(null);
                askSide(traySource);
              }
            : undefined
        }
      />
    );

    const primaryAction = computed(() => {
      if (dictation.active())
        return { kind: 'finish', enabled: dictation.recording()?.phase === 'listening' } as const;
      if (props.bakaHome) {
        const reconnect = bakaReconnectPrimary(
          props.bakaHome.feedback(),
          hostOnline(),
          hasContent(),
          canReconnect(),
        );
        if (reconnect) return { kind: 'reconnect', enabled: reconnect === 'reconnect' } as const;
      } else if (canReconnect() && manualHostConnection(rootId)) {
        return { kind: 'reconnect', enabled: true } as const;
      }
      const run = ctrl.runTarget();
      const stopping = ctrl.stoppingTarget();
      if (stopping) return { kind: 'stopping', run } as const;
      if (ctrl.continueRequestBusy()) return { kind: 'continuing' } as const;
      if (sideDraft) return { kind: 'send', enabled: sideDraft.canSend() && !composing() } as const;
      if (!ctrl.sending() && !hasContent()) {
        if (run) return { kind: 'stop', run } as const;
        const resume = ctrl.continuationReady();
        if (resume) return { kind: 'resume', resume } as const;
        if (!ctrl.isRoom()) return { kind: 'dictate' } as const;
      }
      return {
        kind: 'send',
        run,
        enabled: !pendingSheet() && ctrl.canDeliver() && !composing(),
      } as const;
    });
    const actionKey = computed(() => {
      const action = primaryAction();
      const identity =
        action.kind === 'resume'
          ? [action.resume.key, action.resume.highWater]
          : 'run' in action
            ? action.run?.runId
            : null;
      return JSON.stringify([
        generation(),
        composerAvailable(),
        action.kind,
        identity,
        'enabled' in action && action.enabled,
      ]);
    });
    let revision = 0;
    let pressedAt: number | undefined;
    effect(() => {
      actionKey();
      revision++;
    });
    const pressPrimary = () => {
      const pressed = pressedAt;
      pressedAt = undefined;
      if ((pressed !== undefined && pressed !== revision) || !composerAvailable() || disabled())
        return;
      const action = primaryAction();
      switch (action.kind) {
        case 'reconnect':
          void connectSavedHost(rootId);
          break;
        case 'dictate':
          dictation.start();
          break;
        case 'finish':
          dictation.finish();
          break;
        case 'send':
          send('steer', action.run ?? undefined);
          break;
        case 'stop':
          void ctrl.stopRun(action.run);
          break;
        case 'resume':
          void ctrl.continueRun(action.resume, () => !composing());
          break;
      }
    };
    const primarySymbols = {
      refresh: 'arrow.clockwise',
      mic: 'mic',
      check: 'checkmark',
      stop: 'stop.fill',
      play: 'play.fill',
      send: 'arrow.up',
    };
    const glyph = (): keyof typeof primarySymbols => {
      switch (primaryAction().kind) {
        case 'reconnect':
          return 'refresh';
        case 'dictate':
          return 'mic';
        case 'finish':
          return 'check';
        case 'stop':
        case 'stopping':
          return 'stop';
        case 'resume':
          return 'play';
        case 'continuing':
          return hasContent() ? 'send' : 'play';
        default:
          return 'send';
      }
    };
    const actionLabel = () => {
      switch (primaryAction().kind) {
        case 'reconnect': {
          const action = primaryAction();
          return 'enabled' in action && !action.enabled ? tr('Reconnecting…') : tr('Reconnect');
        }
        case 'dictate':
          return tr('Dictate message');
        case 'finish':
          return tr('Finish dictation');
        case 'stop':
          return tr('Stop current reply');
        case 'stopping':
          return ctrl.stoppingTarget()?.phase === 'unknown'
            ? tr('Stop not confirmed. Refresh to check the reply.')
            : tr('Stopping reply…');
        case 'resume':
          return tr('Continue reply');
        case 'continuing':
          return tr('Continuing reply…');
        default:
          return isRunning() && !sideDraft ? tr('Steer now') : tr('Send message');
      }
    };
    const disabled = () => {
      const action = primaryAction();
      return (
        action.kind === 'stopping' ||
        action.kind === 'continuing' ||
        (!hostOnline() &&
          action.kind !== 'reconnect' &&
          action.kind !== 'dictate' &&
          action.kind !== 'finish') ||
        ('enabled' in action && !action.enabled)
      );
    };
    const canAskInMenu = () => primaryAction().kind === 'send' && !disabled() && canAskFromTray();
    const composerMenu = (): MenuButtonItem[] => {
      if (primaryAction().kind !== 'send' || !hostOnline()) return [];
      const actions = runActions();
      return [
        ...(actions && !actions.queue.disabled ? [actions.queue] : []),
        ...(canAskInMenu()
          ? [{ id: 'ask-side', label: tr('Ask Side Question'), icon: 'arrow.turn.down.right' }]
          : []),
        ...(actions
          ? [{ id: 'stop-section', label: '', inline: true, items: [actions.stop] }]
          : []),
      ];
    };
    const quietPrimary = () => glyph() === 'mic' || (!!props.bakaHome && glyph() === 'refresh');
    const dimPrimary = () =>
      disabled() && (hostOnline() || props.bakaHome?.feedback() !== 'online');
    const primaryButton = () => (
      <Button
        testID="chat-primary-action"
        disabledStyle={{ opacity: dimPrimary() ? 0.45 : 1 }}
        hitSlop={4}
        ios={{
          largeContentSymbol: primarySymbols[glyph()],
        }}
        accessibilityLabel={actionLabel()}
        disabled={disabled()}
        accessibilityState={{
          busy:
            primaryAction().kind === 'stopping' ||
            primaryAction().kind === 'continuing' ||
            (primaryAction().kind === 'reconnect' && !primaryAction().enabled) ||
            (primaryAction().kind === 'finish' && disabled()),
        }}
        onPressDown={() => {
          pressedAt = revision;
        }}
        onPress={pressPrimary}
        activeStyle={
          quietPrimary()
            ? glassContentPressStyle()
            : {
                backgroundColor: token(
                  glyph() === 'stop' ? 'glass-destructive-pressed-bg' : 'glass-primary-pressed-bg',
                ),
              }
        }
        style={{
          width: 36,
          height: 36,
          borderRadius: 18,
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
          backgroundColor: quietPrimary()
            ? 'transparent'
            : token(
                dimPrimary()
                  ? 'surface-muted'
                  : glyph() === 'stop'
                    ? 'surface-elevated'
                    : 'glass-accent',
              ),
        }}
      >
        <Icon
          name={glyph()}
          color={token(
            dimPrimary()
              ? 'glass-muted'
              : quietPrimary()
                ? 'glass-foreground'
                : glyph() === 'stop'
                  ? 'glass-destructive'
                  : 'glass-primary-fg',
          )}
          size={quietPrimary() ? 20 : 18}
          strokeWidth={2.3}
        />
      </Button>
    );

    const pendingDock = (inSheet: boolean) => (
      <ComposerPendingDock
        ctrl={ctrl}
        rootId={rootId}
        sessionId={sessionId}
        editor={queueEditor}
        inSheet={inSheet}
        showQueue={hasQueueDock() && (inSheet || !compact())}
        onOpenPending={openPending}
        onEdit={editQueuedMessage}
        compactDelivery={!inSheet && (compact() || !!keyboardFrame().height)}
        expanded={queueExpanded()}
        onExpandedChange={queueExpanded.set}
        generation={generation()}
        dictating={dictation.active()}
        onPreview={openRemotePreview}
        focusComposer={() => {
          composerSheet.set(null);
          inputRef?.focus();
        }}
      />
    );

    const canShowBakaTasksBar = () =>
      isBaka() &&
      props.active() &&
      hostOnline() &&
      !selection.active() &&
      !searching() &&
      !compact() &&
      !keyboardHeight() &&
      !hasReferences() &&
      !attachmentCount() &&
      !hasQueueDock() &&
      !hasDeliveryDock() &&
      !dictation.active() &&
      !suggestions.visible() &&
      !dropHint();
    const canShowBakaBar = () => !!props.bakaHome && canShowBakaTasksBar();
    const predictionVisible = signal(false);
    const showPins = () =>
      canShowBakaBar() &&
      composerAvailable() &&
      canSendTemplate() &&
      canUsePinnedPrompts(ctrl.settledObservation()) &&
      !hasInteractions() &&
      (platform.os === 'ios' || !workGroups().activeCount) &&
      !hasContent() &&
      !predictionVisible();
    const PinnedPrompts = () => (
      <BakaPrompts
        rootId={rootId}
        generation={generation()}
        visible={showPins()}
        onInsert={(text) => {
          if (!inputRef || pickerBlocked() || composerText()) return;
          inputRef.focus();
          insertComposer({ start: 0, end: 0 }, text);
        }}
        onSend={(text) => deliverTemplate('bakaPin', text)}
      />
    );
    const pendingCount = () => choices().length + inlineInteractions().length;
    const choiceAnchor = signal<PendingCardAnchor>();
    const deckAnchor = signal<PendingCardAnchor>();
    const footerHeight = signal(0);
    const contentHeight = signal(0);
    const scrollY = signal(0);
    const pastStart = signal(false);
    const firstPending = () => (choices().length ? choiceAnchor() : deckAnchor());
    // Footer children report positions relative to the footer, not to the List.
    const footerTop = () => contentHeight() - transcriptBottom() - tailGap() - footerHeight();
    const pendingDirection = computed(() => {
      if (!canShowBakaBar() || !pendingCount()) return;
      const anchor = firstPending();
      if (!anchor) return;
      const top = footerTop() + anchor.top - scrollY();
      if (top < transcriptTop() - 1) return 'up';
      if (top + spacing.rowMinHeight > pageHeight() - transcriptBottom()) return 'down';
    });
    const showPending = () => !!pendingDirection();
    const showTasks = () =>
      platform.os !== 'ios' &&
      canShowBakaTasksBar() &&
      !showPending() &&
      workGroups().activeCount > 0;
    const pendingLabel = () =>
      tr('This chat: {count} awaiting your reply', { count: formatCount(pendingCount()) });
    const jumpToPending = () => {
      const list = transcriptRef();
      const anchor = firstPending();
      if (!list || !anchor || !showPending()) return;
      pagingDrag = undefined;
      cancelJump();
      clearSections();
      followLatest.set(false);
      const animated = !reduceMotion() && !screenReaderEnabled();
      const index = displayRows().length - 1;
      // Pin to the last row's trailing edge so measuring virtual rows can't move the target.
      if (index >= 0) {
        list.scrollToIndex({
          index,
          viewPosition: 1,
          viewOffset: transcriptTop() - pageHeight() - listGap() - anchor.top,
          animated,
        });
      } else {
        list.scrollToOffset({ offset: footerTop() + anchor.top - transcriptTop(), animated });
      }
      const heading = anchor.heading();
      if (heading && screenReaderEnabled()) setAccessibilityFocus(heading);
    };
    function BottomDock(dock: { children?: JSX.Element }) {
      return (
        <View
          testID={selection.active() ? 'chat-selection-bar' : 'chat-composer'}
          ios={{
            scrollEdgeElement: transcriptRef()
              ? { scrollView: transcriptRef()!, edge: 'bottom' }
              : undefined,
          }}
          onLayout={({ bounds }) => {
            // A hidden dock reports zero, not the height it needs to come back.
            if (bounds.size.height > 0)
              composerLayout.set({ compact: compact(), height: Math.ceil(bounds.size.height) });
          }}
          style={{
            display: hideComposer() ? 'none' : 'flex',
            flexDirection: 'column',
            position: 'absolute',
            left: 0,
            right: 0,
            bottom: 0,
            marginBottom: keyboardHeight() > 0 ? 'env(keyboard-inset-height)' : insets().bottom,
            paddingLeft: left(),
            paddingRight: right(),
            paddingBottom: bottomGap(),
            pointerEvents: 'box-none',
          }}
        >
          <If when={platform.os === 'android'}>
            <View
              style={{
                position: 'absolute',
                top: 0,
                left: 0,
                right: 0,
                bottom: keyboardHeight() > 0 ? 0 : -insets().bottom,
                pointerEvents: 'none',
                backgroundColor: token('canvas'),
              }}
            />
          </If>
          <If when={!selection.active()} else={<MessageSelectionBar selection={selection} />}>
            {dock.children}
          </If>
        </View>
      );
    }

    return (
      <View
        nativeID={drop?.listening() ? 'maka-chat-drop' : undefined}
        onFileDragEnter={drop?.listening() ? drop.enter : undefined}
        onFileDragLeave={drop?.listening() ? drop.leave : undefined}
        onFileDrop={drop?.listening() ? drop.receive : undefined}
        onLayout={({ bounds }) => pageHeight.set(bounds.size.height)}
        style={{ flex: 1, backgroundColor: token('canvas') }}
      >
        <If when={transcriptLayout().headerTop}>
          {(top) => (
            <View
              style={{
                paddingTop: top(),
                paddingLeft: left(),
                paddingRight: right(),
              }}
            >
              <If when={homeTitle()}>
                {(name) => (
                  <ActionButton
                    title={'← ' + tr('Back to {name}', { name: name() })}
                    variant="glassQuiet"
                    compact
                    minHeight={44}
                    onPress={() => props.onHomeRoom?.(session())}
                  />
                )}
              </If>
              <If when={ctrl.jumping()}>
                <Text
                  style={{ ...type.footnote, textAlign: 'center', color: token('glass-muted') }}
                >
                  {tr('Loading…')}
                </Text>
              </If>
              <If when={ctrl.roomWindow()}>
                <ActionButton
                  title={tr('Scroll to latest')}
                  variant="glassQuiet"
                  compact
                  minHeight={44}
                  onPress={() => scrollToBottom(false)}
                />
              </If>
              <If when={showRoomPins()}>
                <PinnedBanner pins={roomPins()} onJump={(id) => void jumpTo(id)} />
              </If>
            </View>
          )}
        </If>
        <If when={ctrl.isRoom() && roomSpace.escapedFromPlugin()}>
          <View
            style={{
              paddingTop: transcriptLayout().headerTop ? 0 : insets().top,
              paddingLeft: left(),
              paddingRight: right(),
            }}
          >
            <RoomSpaceReturnBanner
              spaceTitle={roomSpace.primaryTitle()}
              onReturn={roomSpace.returnToSpace}
              onOpenSpaces={roomSpace.openSpaces}
            />
          </View>
        </If>
        <List
          ref={(ref) => transcriptRef.set(ref)}
          // NSH blocks ancestor pans, not the responder's own UIScrollView. Rows recycle.
          scrollable={!strokeMode()}
          onStartShouldSetResponderCapture={captureStroke}
          onResponderGrant={() => {
            strokeMode.set(selection.active() ? 'extending' : 'starting');
            return true;
          }}
          onResponderStart={({ touches }) => {
            if (touches.length !== 2) endStroke();
          }}
          onResponderMove={({ touches }) => {
            stroke?.move(touches);
            if (stroke?.cancelled || !canStroke()) endStroke();
          }}
          onResponderEnd={() => {
            stroke?.finish();
            endStroke();
          }}
          onResponderReject={endStroke}
          onResponderTerminate={endStroke}
          onResponderTerminationRequest={() => !strokeMode()}
          testID="chat-transcript"
          each={displayRows()}
          keyExtractor={(item) => item.key}
          estimatedItemSize={100}
          style={{ flex: 1, opacity: transcriptOpacity }}
          keyboardDismissMode="on-drag"
          keyboardShouldPersistTaps="handled"
          maintainVisibleContentPosition={
            !selection.active() && !focusedQuestion() && followLatest()
              ? { autoscrollToBottomThreshold: 64 }
              : {}
          }
          onLoadMoreAtStart={loadEarlierFromDrag}
          loadMoreAtStartThreshold={0.2}
          viewabilityConfig={{
            viewportInset: strokeInsets(),
          }}
          onViewableItemsChange={({ viewableItems }) => visibleRows.set(viewableItems)}
          onLayout={({ bounds }) => {
            stroke?.layout();
            readingWidth.set(bounds.size.width - left() - right());
            folded.set(reading.viewportHeight(folded(), bounds.size.height));
          }}
          onContentSizeChange={({ size }) => {
            if (!openedTranscript && displayRows()[0]?.kind === 'local') {
              openedTranscript = true;
              transcriptRef()?.scrollToEnd({ animated: false });
            }
            if (props.bakaHome) contentHeight.set(size.height);
            stroke?.layout();
            folded.set(reading.contentHeight(folded(), size.height));
          }}
          onScrollDragStart={({ offset }) => {
            endStroke();
            if (ctrl.isRoom()) openedTranscript = true;
            if (props.active() && showContext()) reading.start();
            sectionRequest++;
            if (quoteJump()?.kind === 'seeking') cancelJump();
            pagingDrag =
              searching() || ctrl.loading() || loadingEarlier() || ctrl.earlierFailed()
                ? undefined
                : generation();
            // UIKit reports a drag even when a short transcript only bounces.
            if (offset.y <= 1 && !reading.canScroll()) loadEarlierFromDrag();
          }}
          onScrollDragEnd={reading.end}
          onScroll={({ offset, delta, size, contentSize }) => {
            transcriptOffset = offset.y;
            stroke?.scroll(offset.y);
            if (ctrl.isRoom() && !openedTranscript) return;
            if (props.bakaHome) scrollY.set(offset.y);
            if (platform.os === 'android' || fontScale() >= 2) pastStart.set(offset.y > 1);
            const end = contentSize.height - size.height;
            folded.set(reading.move(folded(), delta.y, offset.y, contentSize.height, size.height));
            const nearEnd = end - offset.y <= 64;
            if (nearEnd) awaySince.set(null);
            else if (!ctrl.roomWindow() && !showLatest() && ctrl.historyLoaded()) {
              awaySince.set(
                ctrl.isRoom()
                  ? (ctrl.roomMessages().at(-1)?.sequence ?? 0)
                  : (ctrl.historyFence()?.through ?? 0),
              );
            }
            if (!searchHit()) {
              if (delta.y < 0 && !nearEnd) followLatest.set(false);
              if (nearEnd && !loadingEarlier()) followLatest.set(true);
            }
            if (delta.y < 0 && offset.y <= size.height * 0.2) loadEarlierFromDrag();
          }}
          onScrollEnd={() => {
            pagingDrag = undefined;
          }}
          contentStyle={{
            paddingLeft: left(),
            paddingRight: right(),
            // Keep the start gutter stable when the pill hides so reading position doesn't move.
            paddingTop: transcriptLayout().listTop,
            paddingBottom: transcriptBottom() + tailGap(),
            gap: listGap(),
          }}
          empty={
            <If
              when={
                props.bakaHome &&
                ctrl.historyLoaded() &&
                hostOnline() &&
                !ctrl.error() &&
                !hasLivePreview() &&
                !hasInteractions() &&
                !keyboardFrame().height
              }
              else={
                <If
                  when={
                    !pending &&
                    hostOnline() &&
                    ctrl.loading() &&
                    !ctrl.historyLoaded() &&
                    !localRows().length &&
                    !hasLivePreview() &&
                    !hasInteractions() &&
                    !ctrl.error()
                  }
                >
                  <TranscriptSkeleton />
                </If>
              }
            >
              <View
                style={{ alignItems: 'center', gap: 12, paddingTop: windowSize().height * 0.19 }}
              >
                <Icon name="baka" size={56} color={token('primary')} />
                <Text style={{ ...type.headline, color: token('foreground') }}>
                  {tr('What can I help you with?')}
                </Text>
                <Text
                  style={{
                    ...type.subheadline,
                    color: token('muted-foreground'),
                    numberOfLines: 1,
                  }}
                >
                  {savedHosts().length === 1
                    ? tr('Connected to {name}', { name: hostName() })
                    : undefined}
                </Text>
              </View>
            </If>
          }
          header={
            <View style={{ gap: 8, paddingBottom: transcriptGap - listGap() }}>
              <If when={!ctrl.isRoom()}>
                <ChatRotors
                  style={{ position: 'absolute', width: 0, height: 0 }}
                  labels={[
                    tr('User messages'),
                    tr('Agent replies'),
                    tr('Code blocks'),
                    tr('Errors'),
                  ]}
                  onJump={({ row, depth }) => {
                    const index = Number(row.split(':', 2)[1]);
                    const item = displayRows()[index];
                    if (!props.active() || !item || row !== 'chat-row:' + index + ':' + item.key)
                      return;
                    pagingDrag = undefined;
                    jumpToIndex(index, false, depth);
                  }}
                />
              </If>
              <If when={localFailed()}>
                <ActionButton variant="quiet" compact title={tr('Retry')} onPress={retryStorage} />
              </If>
              <If when={searching() ? null : ctrl.roomWindow()?.page.before}>
                {(id) => (
                  <ActionButton
                    disabled={ctrl.jumping()}
                    title={tr('Earlier messages')}
                    variant="glassQuiet"
                    onPress={() => void jumpTo(id(), true)}
                  />
                )}
              </If>
              <If when={sideDraft?.error() ?? ctrl.error() ?? ctrl.roomError()}>
                {(message) => (
                  <BannerNotice
                    tone={sideDraft?.uncertain() ? 'warning' : 'destructive'}
                    title={message()}
                    actionLabel={sideDraft?.uncertain() ? tr('View All Side Questions') : undefined}
                    onAction={showAllSides}
                  />
                )}
              </If>
              <If when={!searching() && !ctrl.roomWindow() && loadingEarlier()}>
                <Text
                  style={{
                    ...type.footnote,
                    color: token('muted-foreground'),
                    textAlign: 'center',
                  }}
                >
                  {tr('Loading…')}
                </Text>
              </If>
              <If
                when={
                  !searching() &&
                  !ctrl.roomWindow() &&
                  (bakaEarlierFailed() || (ctrl.earlierFailed() && hasMoreBefore()))
                }
              >
                <View style={{ alignItems: 'center' }}>
                  <ActionButton
                    title={tr('Retry')}
                    variant="quiet"
                    compact
                    onPress={() =>
                      bakaEarlierFailed() ? bakaFailure.set(undefined) : startEarlier(true)
                    }
                  />
                </View>
              </If>
            </View>
          }
          footer={
            <View
              onLayout={
                props.bakaHome ? ({ bounds }) => footerHeight.set(bounds.size.height) : undefined
              }
              style={{ gap: 16 }}
            >
              <If when={ctrl.roomWindow()?.page.after}>
                {(id) => (
                  <ActionButton
                    disabled={ctrl.jumping()}
                    title={tr('Later messages')}
                    variant="glassQuiet"
                    onPress={() => void jumpTo(id(), true)}
                  />
                )}
              </If>
              {/* Live Streaming Preview */}
              <If when={hasLivePreview()}>
                <View style={{ width: '100%', gap: 4 }}>
                  <If when={workStatus() && !liveTurn()}>
                    <CollapsibleActivity
                      activity={liveActivity()}
                      live={liveProps()}
                      expanded={footerExpanded() === liveSegment() && !!liveSegment()}
                      onToggle={() =>
                        footerExpanded.set(
                          footerExpanded() === liveSegment() ? undefined : liveSegment(),
                        )
                      }
                    />
                  </If>
                  <If when={ctrl.livePreview().body.trim().length > 0}>
                    <View selectable ios={{ detectSelectionData: true }}>
                      <ReplyMarkdown
                        part={ctrl.livePreview().bodyParts}
                        sessions={specSessions}
                        body={ctrl.livePreview().body}
                        options={{
                          streaming: isRunning(),
                          preserveLineBreaks: true,
                        }}
                        streamReveal={{
                          ...CHAT_STREAM_PRESET,
                          active: isRunning(),
                        }}
                        selectable
                        styles={{
                          paragraph: { color: token('foreground'), fontSize: 16, lineHeight: 24 },
                        }}
                        onShareFile={shareWorkspaceFile}
                        media={imagesFor(liveTurnId)}
                        onLink={onLink}
                      />
                    </View>
                  </If>
                </View>
              </If>

              <If when={ctrl.interactionError()}>
                {(message) => (
                  <View style={{ gap: 8 }}>
                    <BannerNotice
                      tone="warning"
                      title={tr('Could not sync Pending')}
                      detail={message()}
                    />
                    <ActionButton
                      variant="secondary"
                      title={tr('Retry')}
                      disabled={!inlineAvailable()}
                      onPress={() => void ctrl.loadInteractions()}
                    />
                  </View>
                )}
              </If>
              <Each
                of={choices()}
                key={(card) => card.generation + ':' + card.sequence + ':' + card.choices.id}
              >
                {(card, index) => (
                  <BakaChoiceCard
                    onAnchor={props.bakaHome && index() === 0 ? choiceAnchor.set : undefined}
                    rootId={rootId}
                    sessionId={sessionId}
                    card={card()}
                    onSettled={(source, title, accepted) => {
                      if (props.active() && generation() === source)
                        choiceFeedback.show({ title, accepted });
                    }}
                    disabled={!inlineAvailable() || !!computer() || session().archived}
                  />
                )}
              </Each>
              <Each of={choiceFeedback.outcomes()}>
                {(receipt) => (
                  <ApprovalOutcome title={receipt().title} accepted={receipt().accepted} />
                )}
              </Each>
              <ApprovalDeck
                onQuestionFocusChange={platform.os === 'ios' ? changeQuestionFocus : undefined}
                onAnchor={props.bakaHome ? deckAnchor.set : undefined}
                pending={inlineInteractions()}
                receipts={feedback.outcomes()}
                sourceLine={savedHosts().length > 1 ? hostName() + ' · ' + session().title : ''}
                sessionTitle={session().title}
                disabled={!deckAvailable() || !ctrl.interactionsReady()}
                submitting={ctrl.responding() !== null}
                onHandoff={(heading) => {
                  const target = heading ?? inputRef;
                  if (target && screenReaderEnabled() && deckAvailable())
                    setAccessibilityFocus(target);
                }}
                onRespond={async (record, answer) => {
                  const connection = generation();
                  const inline = inlineInteractions().length === 1 && !feedback.outcome();
                  const accepted = await ctrl.respondInteraction(record, answer);
                  if (accepted !== null && props.active() && generation() === connection) {
                    const showInline = inline && !inlineInteractions().length;
                    feedback.show({ record, accepted, inline: showInline });
                    if (showInline && deckAvailable())
                      announce(accepted ? tr('Allowed') : tr('Denied'));
                  }
                }}
              />
              {/* Scroll pins with the last reply. Toggling a dock row at the tail
                  threshold would change the padding used to measure that distance. */}
              <If when={props.bakaHome && hasChatSettings() && transcript().length > 0}>
                <PinnedPrompts />
              </If>
            </View>
          }
        >
          {(row, index) => {
            const roomRow = () => {
              const current = row();
              return current.kind === 'room' ? current : null;
            };
            const turnRow = () => {
              const current = row();
              return current.kind === 'agent' ? current : null;
            };
            const localRow = () => {
              const current = row();
              return current.kind === 'local' ? current.message : undefined;
            };
            const rowGap = () => {
              if (!isBaka()) return 0;
              const following = displayRows()[index() + 1];
              const next = following?.kind === 'agent' ? following : undefined;
              if (next?.wake) return 2;
              const current = turnRow();
              if (platform.os === 'ios' && current) {
                if (standaloneActivity(current)) {
                  if (next) return next.baka ? 0 : 6;
                  if (!compact() && !expandedTurns().has(current.activityKey)) return 4;
                }
                if (next && standaloneActivity(next)) return 4;
              }
              return transcriptGap;
            };
            return (
              <View
                testID={'chat-row:' + index() + ':' + row().key}
                style={{ paddingBottom: rowGap() }}
              >
                <If when={searchHit()?.rowKey === row().key || highlighted() === row().key}>
                  <View
                    accessible
                    accessibilityLabel={
                      searchHit()?.rowKey === row().key
                        ? matchLabel(searchHit(), hasMoreBefore())
                        : tr('Original message')
                    }
                    accessibilityState={{ selected: true }}
                    style={{
                      pointerEvents: 'none',
                      position: 'absolute',
                      top: -5,
                      bottom: rowGap() - 5,
                      left: -6,
                      right: -6,
                      borderColor: token('glass-accent'),
                      borderRadius: spacing.groupRadius,
                      borderWidth: 2,
                      borderLeftWidth: 4,
                    }}
                  />
                </If>
                <If
                  when={roomRow()}
                  else={
                    <If when={turnRow()}>
                      {(turn) => (
                        <If
                          when={turn().goalObjective !== undefined}
                          else={
                            <If
                              when={turn().baka}
                              else={<AgentTranscriptItem turn={turn()} onLocate={locateQuote} />}
                            >
                              {(publication) => (
                                <SwipeReply
                                  disabled={selection.active() || !!strokeMode()}
                                  at={publication().at}
                                  canReply={
                                    platform.os === 'ios' &&
                                    canQuote() &&
                                    !!trimHostWhitespace(publicationText(publication()))
                                  }
                                  onReply={() =>
                                    addQuote(publicationQuote(turn(), publication()), false)
                                  }
                                >
                                  <If when={publication().workerTitle}>
                                    {(title) => (
                                      <If
                                        when={publication().replyToMessageId}
                                        else={
                                          <Text
                                            style={{
                                              ...type.footnote,
                                              color: token('muted-foreground'),
                                              marginBottom: 4,
                                            }}
                                          >
                                            {tr('Agent')} · {title()}
                                          </Text>
                                        }
                                      >
                                        {(requestId) => (
                                          <Button
                                            hitSlop={
                                              platform.os === 'android'
                                                ? { top: 8, bottom: 4 }
                                                : undefined
                                            }
                                            accessibilityLabel={tr('Show original: {text}', {
                                              text: title(),
                                            })}
                                            style={{
                                              minHeight: platform.os === 'android' ? 32 : undefined,
                                              alignSelf: 'flex-start',
                                              flexDirection: 'row',
                                              alignItems: 'center',
                                              gap: 4,
                                              marginBottom: 4,
                                            }}
                                            onPress={() =>
                                              void locateQuote({ requestId: requestId() })
                                            }
                                          >
                                            <Text
                                              style={{
                                                ...type.footnote,
                                                color: token('muted-foreground'),
                                                flexShrink: 1,
                                              }}
                                            >
                                              {tr('Agent')} · {title()}
                                            </Text>
                                            <Icon
                                              name="reply"
                                              size={14}
                                              color={token('muted-foreground')}
                                            />
                                          </Button>
                                        )}
                                      </If>
                                    )}
                                  </If>
                                  <If
                                    when={!publication().files || publication().files?.body.trim()}
                                  >
                                    <PublicationBody turn={turn()} publication={publication()} />
                                  </If>
                                  <If when={publication().files}>
                                    {(files) => (
                                      <HistoryAttachments
                                        items={files().items}
                                        source={(item) => ({ kind: 'artifact', id: item.id })}
                                        onPreview={openRemotePreview}
                                      />
                                    )}
                                  </If>
                                </SwipeReply>
                              )}
                            </If>
                          }
                        >
                          <SwipeReply
                            disabled={selection.active() || !!strokeMode()}
                            at={turn().first.timestamp}
                          >
                            <GoalContinuation objective={turn().goalObjective!} />
                          </SwipeReply>
                        </If>
                      )}
                    </If>
                  }
                >
                  {(room) => (
                    <View>
                      <If when={firstUnread() === room().key}>
                        <View
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 10,
                            paddingBottom: 12,
                          }}
                        >
                          <View
                            style={{ flex: 1, height: 1, backgroundColor: token('separator') }}
                          />
                          <Text
                            style={{
                              ...type.footnote,
                              color: token('glass-accent'),
                              flexShrink: 1,
                              textAlign: 'center',
                            }}
                          >
                            {tr('New messages')}
                          </Text>
                          <View
                            style={{ flex: 1, height: 1, backgroundColor: token('separator') }}
                          />
                        </View>
                      </If>
                      <SwipeReply
                        at={room().message.at}
                        canReply={!roomDisabled() && room().message.deletedAt == null}
                        onReply={() => startReply(room().message)}
                      >
                        <RoomTranscriptItem
                          rootId={rootId}
                          sessionId={sessionId}
                          ownerAvatarId={ctrl.roomState()?.ownerAvatarId}
                          onLink={onLink}
                          onShareFile={shareWorkspaceFile}
                          motionKey={sendMotionKey(rootId, sessionId, room().key)}
                          details={detailsAction(room().key)}
                          message={room().message}
                          members={transcriptMembers()}
                          pinned={
                            ctrl.roomState() ? pinIds().has(room().key) : !!room().message.pinned
                          }
                          disabled={roomDisabled()}
                          reply={replyFor(room().message.replyTo)}
                          replyName={replyName}
                          onJump={(id) => void jumpTo(id)}
                          onReply={startReply}
                          change={(action) => void ctrl.changeRoom(action)}
                          onPreview={openRemotePreview}
                          expanded={expandedUserMessages().has(room().key)}
                          onToggle={() => toggleUserMessage(room().key)}
                        />
                      </SwipeReply>
                    </View>
                  )}
                </If>
                <If when={localRow()}>
                  {(message) => (
                    <If
                      when={message().mine}
                      else={
                        <Markdown
                          markdown={message().text}
                          options={{ preserveLineBreaks: true, links: false, images: false }}
                          codeBlockActions={[]}
                          styles={{ paragraph: { ...type.body, color: token('foreground') } }}
                        />
                      }
                    >
                      <UserBubble>
                        <Text style={{ ...type.body, color: token('foreground') }}>
                          {message().text}
                        </Text>
                      </UserBubble>
                    </If>
                  )}
                </If>
                <If when={turnRow() ?? roomRow()}>
                  {(visible) => <MessageCaption row={visible()} />}
                </If>
              </View>
            );
          }}
        </List>

        {/* UIKit's own fade can stop above the title when the context pager is mounted. */}
        <If when={glassHeader()}>
          <View
            ios={{
              scrollEdgeElement: transcriptRef()
                ? { scrollView: transcriptRef()!, edge: 'top' }
                : undefined,
            }}
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              right: 0,
              height: headerEdge() + 12,
              pointerEvents: 'none',
              backdropFilter: 'blur(20px)',
              maskImage: `linear-gradient(black ${headerEdge() - 4}px, transparent)`,
            }}
          />
        </If>
        <If when={searching()}>
          <View
            onLayout={({ bounds }) => {
              const height = Math.ceil(bounds.size.height);
              const hit = searchHit();
              const grew = height > searchHeight();
              searchHeight.set(height);
              if (grew && hit) jumpToIndex(hit.index, false);
            }}
            style={{
              position: 'absolute',
              top: transcriptLayout().overlayTop,
              left: left(),
              right: right(),
            }}
          >
            <ChatSearchBar
              keyScope={searchKeyScope}
              active={props.active()}
              rows={transcript()}
              hasEarlier={hasMoreBefore()}
              busy={loadingEarlier() || ctrl.loading() || ctrl.jumping()}
              failed={ctrl.earlierFailed()}
              offline={!hostOnline()}
              onEarlier={(signal) => {
                followLatest.set(false);
                void ctrl.loadEarlier(ctrl.earlierFailed(), { signal });
              }}
              hit={searchHit()}
              onMatch={searchHit.set}
              onJump={jumpToIndex}
              onClose={closeSearch}
            />
          </View>
        </If>
        <If when={showContext() && !titleOwnsContext() && !tuckedPin()}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              left: 0,
              right: 0,
              paddingTop: transcriptLayout().overlayTop,
              paddingLeft: left(),
              paddingRight: right(),
              alignItems: 'center',
              pointerEvents: 'box-none',
            }}
          >
            <View
              testID="chat-context"
              style={{
                maxWidth: '100%',
                width: !dropHint() && contextPins().items.length ? '100%' : 'auto',
                alignItems: 'center',
                pointerEvents: 'box-none',
              }}
            >
              <If
                when={!dropHint() && contextPins().items.length}
                else={
                  <View
                    class={`transition-opacity duration-${motion.indicatorIn} motion-reduce:transition-none`}
                    onLayout={({ bounds }) => pillHeight.set(Math.ceil(bounds.size.height))}
                    style={{
                      opacity:
                        !dropHint() &&
                        !foldedStatus() &&
                        (props.bakaHome || hostOnline()) &&
                        !ctrl.forking() &&
                        (folded() ||
                          !subtitleLine() ||
                          ((platform.os === 'android' || fontScale() >= 2) &&
                            !props.bakaHome &&
                            !ctrl.isRoom() &&
                            !pending &&
                            !side() &&
                            pastStart()))
                          ? 0
                          : 1,
                      ...glassSurfaceStyle(spacing.pillRadius),
                      maxWidth: '100%',
                      paddingHorizontal: 10,
                      paddingVertical: 3,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                      pointerEvents: 'none',
                    }}
                  >
                    <View accessible accessibilityLabel={hostStatusText(rootId)}>
                      <StatusDot kind={hostStatusKind(rootId)} size={7} />
                    </View>
                    <Text
                      testID="chat-context-label"
                      style={{
                        ...type.footnote,
                        color: token('glass-muted'),
                        minWidth: 0,
                        flexShrink: 1,
                        numberOfLines: 1,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {dropHint() ?? foldedStatus() ?? subtitleLine()}
                    </Text>
                  </View>
                }
              >
                <ChatContext
                  inline={glassHeader()}
                  pins={contextPins().items}
                  working={contextPins().working}
                  active={props.active() && lifecycle() === 'active'}
                  folded={folded()}
                  status={foldedStatus()}
                  rootId={rootId}
                  page={contextPage()}
                  onSelect={(id) => selectedPin.set(id)}
                  onOpen={(id) => {
                    selectedPin.set(id);
                    selectNavigationAction(id, contextSource(id));
                  }}
                />
              </If>
            </View>
          </View>
        </If>

        <If when={computer() || showJumps() || !!exporting()}>
          <View
            style={{
              position: 'absolute',
              top: transcriptTop(),
              left: left(),
              right: right(),
              bottom: composerHeight() + 8,
              marginBottom: keyboardHeight() > 0 ? 'env(keyboard-inset-height)' : insets().bottom,
              justifyContent: 'flex-end',
              gap: 8,
              pointerEvents: 'box-none',
            }}
          >
            <If when={computer()}>
              {(run) => <ComputerPreview run={run()} close={closeComputer} />}
            </If>
            <If when={exporting()}>
              {(job) => (
                <View
                  testID="chat-export-progress"
                  role="status"
                  style={{
                    backgroundColor: token('surface-elevated'),
                    borderColor: token('border'),
                    borderWidth: increaseContrast() ? 1 : spacing.hairline,
                    borderRadius: spacing.panelRadius,
                    borderCurve: 'continuous',
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 12,
                    paddingLeft: 14,
                    paddingRight: 8,
                    paddingVertical: 8,
                  }}
                >
                  <View style={{ width: 24, alignItems: 'center', justifyContent: 'center' }}>
                    <Icon name="file" size={18} color={token('primary')} />
                  </View>
                  <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
                    <Text
                      style={{
                        ...type.subheadlineMedium,
                        color: token('foreground'),
                        numberOfLines: 1,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {job().name}
                    </Text>
                    <Text
                      style={{
                        ...type.footnote,
                        color: token('muted-foreground'),
                      }}
                    >
                      {tr('Loading…') + ' ' + job().progress() + '%'}
                    </Text>
                  </View>
                  <ActionButton
                    title={tr('Cancel')}
                    variant="quiet"
                    compact
                    pill
                    minHeight={spacing.rowMinHeight}
                    onPress={cancelExport}
                  />
                </View>
              )}
            </If>
            <If when={showJumps()}>
              <View
                style={{
                  alignSelf: 'flex-end',
                  flexDirection: 'row',
                  gap: 20,
                  glassContainerSpacing: 16,
                  alignItems: 'center',
                  pointerEvents: 'box-none',
                }}
              >
                <If when={sections()}>
                  {(active) => (
                    <MenuButton
                      accessibilityLabel={tr('Reply sections')}
                      items={active().headings.map((h, index) => ({
                        id: active().key + ':' + h.blockIndex,
                        label: formatCount(index + 1) + '. ' + h.text,
                      }))}
                      onSelect={({ id }) => void visitSection(id)}
                    >
                      <View
                        testID="chat-reply-sections"
                        style={{
                          ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
                          width: spacing.rowMinHeight,
                          height: spacing.rowMinHeight,
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                      >
                        <Icon name="sections" color={token('glass-foreground')} size={20} />
                      </View>
                    </MenuButton>
                  )}
                </If>
                <If when={workerJump()}>
                  {(target) => (
                    <Button
                      testID="chat-unread-worker"
                      activeStyle={glassContentPressStyle()}
                      accessibilityLabel={
                        tr('Agent') +
                        ' · ' +
                        tr('New messages: {count}', { count: workerCount(target()) })
                      }
                      onPress={() => void locateQuote(target())}
                      style={{
                        ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
                        minHeight: spacing.rowMinHeight,
                        paddingHorizontal: 10,
                        flexDirection: 'row',
                        gap: 6,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Text style={{ ...type.subheadlineMedium, color: token('glass-foreground') }}>
                        {workerCount(target())}
                      </Text>
                      <Icon name="chat" color={token('glass-foreground')} size={20} />
                    </Button>
                  )}
                </If>
                <If when={!!quoteJump() || !!sectionOrigin()}>
                  <QuoteReturnButton
                    latest={latestControl()}
                    seeking={quoteJump()?.kind === 'seeking'}
                    onPress={() => (quoteJump() ? returnFromQuote() : returnFromSection())}
                  />
                </If>
                <Presence
                  when={latestControl() !== 'absent'}
                  class={`transition-[opacity,transform] duration-${motion.overlayEnter} ease-[cubic-bezier(0.22,1,0.36,1)] motion-reduce:transition-none`}
                  startingClass="opacity-0 translate-y-[8px] scale-[0.94]"
                  endingClass={`opacity-0 translate-y-[6px] scale-[0.94] duration-${motion.overlayExit}`}
                  style={{ pointerEvents: latestControl() !== 'absent' ? 'auto' : 'none' }}
                >
                  <Button
                    testID="chat-latest"
                    accessibilityLabel={latestLabel()}
                    disabled={latestControl() === 'absent'}
                    onPress={() => {
                      if (latestControl() !== 'absent') jumpToLatest();
                    }}
                    activeStyle={
                      useLiquidGlass()
                        ? undefined
                        : { backgroundColor: token('glass-action-pressed-bg') }
                    }
                    style={{
                      ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
                      minWidth: spacing.rowMinHeight,
                      minHeight: spacing.rowMinHeight,
                      paddingHorizontal: 10,
                      flexDirection: 'row',
                      gap: 6,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                  >
                    <If when={newMessages() > 0}>
                      <Text style={{ ...type.subheadlineMedium, color: token('glass-foreground') }}>
                        {formatCount(newMessages())}
                      </Text>
                    </If>
                    <Icon name="arrowDown" color={token('glass-foreground')} size={20} />
                  </Button>
                </Presence>
              </View>
            </If>
          </View>
        </If>
        <BottomDock>
          <Presence
            when={
              !!props.bakaHome &&
              !hostOnline() &&
              !!hostById(rootId) &&
              (disconnected(props.bakaHome.feedback()) || connecting(props.bakaHome.feedback()))
            }
            class={`transition-opacity duration-${motion.connectionFade} motion-reduce:transition-none`}
            startingClass="opacity-0"
            endingClass={`opacity-0 duration-${motion.connectionFade}`}
          >
            <BannerNotice
              compact
              tone="warning"
              title={tr('{name} disconnected. History and drafts are preserved.', {
                name: hostName(),
              })}
              actionLabel={primaryAction().kind === 'reconnect' ? undefined : tr('Retry')}
              actionDisabled={!canReconnect()}
              onAction={() => void connectSavedHost(rootId)}
            />
          </Presence>
          <If when={draft().reply}>
            {(reply) => (
              <RoomReplyBar
                reply={reply()}
                name={replyName(reply())}
                onJump={(id) => void jumpTo(id)}
                onCancel={() => ctrl.replyTo()}
              />
            )}
          </If>
          <If when={mentionChoices().length}>
            <RoomMentions
              rootId={rootId}
              sessionId={sessionId}
              members={mentionChoices()}
              allMembers={members()}
              onPick={pickMention}
              compact={compact()}
            />
          </If>
          <If when={showPending()}>
            <Button
              testID="baka-pending"
              accessibilityLabel={pendingLabel()}
              onPress={jumpToPending}
              style={{
                ...glassSurfaceStyle(spacing.pillRadius, { interactive: true }),
                minHeight: platform.os === 'android' ? 48 : spacing.rowMinHeight,
                paddingHorizontal: 14,
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                gap: 8,
                marginBottom: 6,
              }}
            >
              <Text
                style={{
                  ...type.subheadlineMedium,
                  flexShrink: 1,
                  color: token('glass-foreground'),
                }}
              >
                {pendingLabel()}
              </Text>
              <View
                style={{ transform: [{ rotate: pendingDirection() === 'up' ? '180deg' : '0deg' }] }}
              >
                <Icon name="arrowDown" size={15} color={token('glass-muted')} />
              </View>
            </Button>
          </If>
          <If when={showTasks()}>
            <BakaTaskButton groups={workGroups()} onPress={() => workSheetOpen.set(true)} />
          </If>
          <If when={hasChatSettings()}>
            <If when={props.bakaHome && !displayRows().length}>
              <PinnedPrompts />
            </If>
            <PredictionRow
              onVisible={props.bakaHome ? predictionVisible.set : undefined}
              rootId={rootId}
              sessionId={sessionId}
              ctrl={ctrl}
              active={props.active()}
              occupied={
                hasContent() ||
                dictation.active() ||
                suggestions.visible() ||
                !!showTasks() ||
                (!!props.bakaHome && hasInteractions())
              }
              insert={editComposer}
            />
          </If>
          <If when={inlineDock() && !suggestions.visible()}>{pendingDock(false)}</If>
          <If when={attachments && !compact() && attachmentCount() && !suggestions.visible()}>
            <AttachmentStrip composer={attachments!} onPreview={openDraftPreview} />
          </If>
          <If when={suggestions.visible()}>
            <SuggestionList state={suggestions} maxHeight={suggestionHeight()} />
          </If>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'flex-end',
              gap: 8,
              pointerEvents: 'box-none',
            }}
          >
            <If when={dictation.active()}>
              <Button
                ios={{ largeContentSymbol: 'xmark' }}
                accessibilityLabel={tr('Cancel dictation')}
                onPress={dictation.cancel}
                activeStyle={
                  useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
                }
                style={leadingButton()}
              >
                <Icon name="close" size={20} color={token('glass-foreground')} />
              </Button>
            </If>
            <If when={!dictation.active() && composerItems().length}>
              <MenuButton
                testID="chat-composer-actions"
                accessibilityLabel={
                  ctrl.isRoom() && !compact() && hostOnline() && !scanTextAvailable()
                    ? tr('Add attachments')
                    : tr('Composer actions')
                }
                items={composerItems()}
                onSelect={({ id }) => {
                  if (!composerAvailable() || dictation.active()) return;
                  closeSearch();
                  if (id === 'reconnect' && canReconnect()) void connectSavedHost(rootId);
                  else if (id === 'scanText' && canScanText())
                    inputRef?.command('captureTextFromCamera');
                  else if (id === 'dictate') dictation.start();
                  else if (id === 'commands') suggestions.trigger('/');
                  else if (id === 'templates') openPicker();
                  else if (id === 'latest') jumpToLatest();
                  else if (id === 'quotes') composerSheet.set('quotes');
                  else if (id === 'attachments') composerSheet.set('attachments');
                  else if (id === 'photos' || id === 'camera' || id === 'files' || id === 'scan')
                    void attachments?.pick(id);
                  else if (id === 'pending') openQueue();
                }}
                activeStyle={
                  useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
                }
                style={leadingButton()}
              >
                <Icon
                  name={compact() && attachmentFailed() ? 'warning' : 'plus'}
                  size={20}
                  color={token(attachmentFailed() ? 'glass-destructive' : 'glass-foreground')}
                />
              </MenuButton>
            </If>
            <View
              ref={composerDrop}
              testID="chat-composer-input"
              accessible={false}
              onPress={pendingSheet() || sideDraft?.busy() ? undefined : () => inputRef?.focus()}
              style={{
                ...glassSurfaceStyle(24),
                ...(!useLiquidGlass() &&
                  sideDraft && { borderColor: token('primary'), borderWidth: 1 }),
                flex: 1,
                minWidth: 0,
                minHeight: composerMinHeight(),
                paddingLeft: 16,
                paddingRight: 6,
                paddingVertical: 6,
              }}
            >
              <If when={!compact() && hasReferences() && !suggestions.visible()}>
                {quoteStrip(false)}
              </If>
              <If when={dictation.recording()}>
                {(current) => <DictationStatus recording={current()} />}
              </If>
              <If
                when={
                  platform.os !== 'ios' &&
                  !sideDraft &&
                  !selection.active() &&
                  !ctrl.isRoom() &&
                  ctrl.models().length > 0
                }
              >
                <View style={{ flexDirection: 'row', alignItems: 'center', marginBottom: 4 }}>
                  <MenuButton
                    testID="chat-android-model"
                    accessibilityLabel={tr('Select model') + ', ' + currentModelLabel()}
                    disabled={modelLocked()}
                    title={tr('Model')}
                    items={modelMenuItems()}
                    onSelect={({ id }) => handleSelectModel(id)}
                    style={{
                      maxWidth: 220,
                      minHeight: spacing.rowMinHeight,
                      justifyContent: 'center',
                      flexShrink: 1,
                      opacity: modelLocked() ? 0.5 : 1,
                    }}
                  >
                    <View
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 4,
                        paddingVertical: 2,
                      }}
                    >
                      <Icon name="sparkles" color={token('glass-muted')} size={13} />
                      <Text
                        style={{
                          ...type.caption,
                          fontWeight: '600',
                          color: token('glass-muted'),
                          minWidth: 0,
                          flexShrink: 1,
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {currentModelLabel()}
                      </Text>
                      <Icon name="chevronDown" size={12} color={token('glass-muted')} />
                    </View>
                  </MenuButton>
                </View>
              </If>
              <View style={{ flexDirection: 'row', alignItems: 'flex-end', gap: 6 }}>
                <If
                  when={
                    !props.bakaHome &&
                    !hostOnline() &&
                    (!showContext() || (tuckedPin() && !fitsTitleStatus()))
                  }
                >
                  <View
                    accessible
                    accessibilityLabel={hostStatusText(rootId)}
                    style={{ position: 'absolute', left: -12, bottom: 14 }}
                  >
                    <StatusDot kind={hostStatusKind(rootId)} size={7} />
                  </View>
                </If>
                <Input
                  ref={(r) => (inputRef = r)}
                  multiline
                  accessibilityLabel={tr('Message composer')}
                  accessibilityHint={shortSteerPlaceholder() ? tr('Steer or message…') : undefined}
                  value={composerText()}
                  pasteMaxSize={drop?.pasteMaxSize}
                  onPaste={drop?.listening() ? drop.paste : undefined}
                  onSelectionChange={({ start, end }) => {
                    suggestions.select({ start, end });
                  }}
                  placeholder={
                    sideDraft
                      ? tr('Your question')
                      : shortSteerPlaceholder()
                        ? tr('Message…')
                        : isRunning() && !compact()
                          ? tr('Steer or message…')
                          : props.bakaHome && savedHosts().length > 1
                            ? tr('Message {name}…', { name: hostName() })
                            : tr('Message…')
                  }
                  disabled={pendingSheet() || sideDraft?.busy()}
                  ios={sideDraft ? undefined : { inputAccessoryViewID: accessoryId }}
                  onFocus={() => {
                    closeSearch();
                    suggestions.focused.set(true);
                    bindComposerSend();
                  }}
                  onBlur={() => {
                    suggestions.focused.set(false);
                    unbindComposerSend();
                    closeThinking();
                  }}
                  onChange={({ value }) =>
                    batch(() => {
                      const pending = insertion;
                      insertion = undefined;
                      if (pending?.value === value) {
                        editComposer(pending.source);
                        return;
                      }
                      editComposer(editMentionText(display(), value, suggestions.selection()));
                      suggestions.changed(value);
                    })
                  }
                  onCompositionChange={({ composing: active }) => composing.set(active)}
                  style={{
                    ...type.body,
                    color: token('glass-foreground'),
                    placeholderColor: token('glass-muted'),
                    backgroundColor: 'transparent',
                    flex: 1,
                    minWidth: 0,
                    alignSelf: 'center',
                    maxHeight: inputMaxHeight(),
                  }}
                />
                <If when={composerMenu().length > 0}>
                  <MenuButton
                    testID="chat-send-options"
                    accessibilityLabel={tr('More')}
                    activeStyle={glassContentPressStyle()}
                    style={{
                      width: 44,
                      height: 44,
                      marginVertical: -4,
                      borderRadius: 22,
                      alignItems: 'center',
                      justifyContent: 'center',
                    }}
                    items={composerMenu()}
                    onSelect={({ id }) => {
                      if (!composerAvailable() || dictation.active()) return;
                      if (id === 'ask-side' && canAskInMenu()) askSide(traySource);
                      else selectRunAction(id);
                    }}
                  >
                    <Icon name="more" color={token('glass-foreground')} size={20} />
                  </MenuButton>
                </If>
                {primaryButton()}
              </View>
            </View>
          </View>
        </BottomDock>

        <If when={platform.os === 'ios' && !sideDraft && !selection.active()}>
          <InputAccessoryView nativeID={accessoryId} style={{ backgroundColor: 'transparent' }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                minHeight: 48,
                paddingLeft: narrow() ? accessoryPadding(insets().left) : left(),
                paddingRight: narrow() ? accessoryPadding(insets().right) : right(),
                gap: narrow() ? 0 : 8,
              }}
            >
              <If
                when={!ctrl.isRoom() && ctrl.models().length > 0}
                else={<View style={{ flex: 1 }} />}
              >
                <MenuButton
                  testID="chat-keyboard-model"
                  accessibilityLabel={tr('Select model') + ', ' + currentModelLabel()}
                  disabled={modelLocked()}
                  title={tr('Model')}
                  items={modelMenuItems()}
                  onSelect={({ id }) => handleSelectModel(id)}
                  // The native menu button covers its host, not the inset glass.
                  style={{ minWidth: narrow() ? 44 : 72, flexShrink: 1, paddingVertical: 4 }}
                >
                  <View
                    testID="chat-keyboard-model-glass"
                    style={{
                      ...glassSurfaceStyle(18),
                      minHeight: 36,
                      paddingHorizontal: 10,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 5,
                      maxWidth: narrow() ? 44 : 150,
                      justifyContent: 'center',
                    }}
                  >
                    <Icon name="sparkles" color={token('glass-foreground')} size={14} />
                    <If when={!narrow()}>
                      <Text
                        style={{
                          ...type.caption,
                          fontWeight: '600',
                          color: token('glass-foreground'),
                          minWidth: 0,
                          flexShrink: 1,
                          numberOfLines: 1,
                          textOverflow: 'ellipsis',
                        }}
                      >
                        {currentModelLabel()}
                      </Text>
                      <Icon name="chevronDown" color={token('glass-foreground')} size={12} />
                    </If>
                  </View>
                </MenuButton>
              </If>

              <If when={usageWidth() > 0}>
                <UsageButton
                  width={usageWidth()}
                  limit={usageWindow()}
                  metrics={contextMetrics()}
                  onPress={() => openDetails()}
                />
              </If>

              <If when={canPickThinking()}>
                <View
                  role="button"
                  testID="chat-thinking-accessory"
                  ios={{ largeContentSymbol: 'slider.horizontal.3' }}
                  accessibilityLabel={tr('Thinking level')}
                  accessibilityState={{ expanded: thinkingOpen() }}
                  disabled={thinkingDisabled()}
                  onPress={() => (thinkingOpen() ? closeThinking() : openThinking())}
                  hitSlop={{ top: 4, bottom: 4 }}
                  activeStyle={
                    useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
                  }
                  style={{
                    ...glassSurfaceStyle(18, { interactive: !thinkingDisabled() }),
                    minWidth: 44,
                    maxWidth: 120,
                    minHeight: 36,
                    paddingHorizontal: 10,
                    flexShrink: 0,
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'center',
                    gap: 5,
                  }}
                >
                  <Icon name="sliders" color={token('glass-foreground')} size={14} />
                  <If when={!iconOnlyAccessory()}>
                    <Text
                      style={{
                        ...type.caption,
                        color: token('glass-foreground'),
                        fontWeight: '600',
                        flexShrink: 1,
                        numberOfLines: 1,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {thinkingLevel() ? thinkingLevelLabel(thinkingLevel()!) : tr('Default')}
                    </Text>
                  </If>
                </View>
              </If>

              <If when={mainDraft()}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    ...glassSurfaceStyle(22),
                  }}
                >
                  <If
                    when={shortcutSlots() >= 3}
                    else={
                      <MenuButton
                        accessibilityLabel={tr('More')}
                        style={{ width: 44, height: 44 }}
                        items={[
                          {
                            id: '@',
                            label: tr('Add a reference'),
                            disabled: !suggestions.canTrigger(),
                          },
                          {
                            id: '$',
                            label: tr('Skills'),
                            disabled: !suggestions.canTrigger(),
                          },
                          {
                            id: '/',
                            label: tr('Commands'),
                            disabled: !suggestions.canTrigger(),
                          },
                          {
                            id: 'history',
                            label: tr('Recent messages'),
                            disabled: !suggestions.canRecall() || !history().length,
                          },
                        ]}
                        onSelect={({ id }) => {
                          if (id === '@' || id === '$' || id === '/') suggestions.trigger(id);
                          else suggestions.history();
                        }}
                      >
                        <View
                          style={{
                            width: 44,
                            height: 44,
                            alignItems: 'center',
                            justifyContent: 'center',
                          }}
                        >
                          <Icon name="more" size={19} color={token('glass-foreground')} />
                        </View>
                      </MenuButton>
                    }
                  >
                    {shortcut(tr('Add a reference'), '@')}
                    {shortcut(tr('Skills'), '$')}
                    <If when={shortcutSlots() >= 4}>{shortcut(tr('Commands'), '/')}</If>
                    {shortcut(tr('Recent messages'))}
                  </If>
                </View>
              </If>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <If
                  when={
                    showChatFilesEntry({ isRoom: ctrl.isRoom(), isBaka: bakaChrome() })
                      .keyboardAccessory
                  }
                >
                  <View
                    role="button"
                    ios={{ largeContentSymbol: 'plus.forwardslash.minus' }}
                    accessibilityLabel={ctrl.isRoom() ? tr('Changes') : tr('Quote diff')}
                    hitSlop={{ top: 4, bottom: 4 }}
                    onPress={openFiles}
                    activeStyle={
                      useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
                    }
                    style={{
                      ...glassSurfaceStyle(18, { interactive: true }),
                      minWidth: 44,
                      minHeight: 36,
                      paddingHorizontal: 10,
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'center',
                      gap: 5,
                    }}
                  >
                    <Icon name="diff" color={token('glass-foreground')} size={14} />
                    <If when={!iconOnlyAccessory()}>
                      <Text
                        style={{
                          ...type.caption,
                          fontWeight: '600',
                          color: token('glass-foreground'),
                        }}
                      >
                        {tr('Changes')}
                      </Text>
                    </If>
                  </View>
                </If>

                <View
                  role="button"
                  ios={{ largeContentSymbol: 'keyboard.chevron.compact.down' }}
                  accessibilityLabel={tr('Dismiss keyboard')}
                  hitSlop={4}
                  onPress={() => {
                    closeThinking();
                    inputRef?.blur();
                  }}
                  activeStyle={
                    useLiquidGlass() ? undefined : { backgroundColor: token('glass-pressed-bg') }
                  }
                  style={{
                    ...glassSurfaceStyle(18, { interactive: true }),
                    width: 36,
                    height: 36,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                >
                  <Icon name="keyboardDown" color={token('glass-foreground')} size={18} />
                </View>
              </View>
            </View>
          </InputAccessoryView>
        </If>

        <If when={dropHint()}>
          <DropHighlight top={insets().top} bottom={bottomInset()} />
        </If>
        <Each of={drop?.review() ? [drop.review()!] : []} key={(review) => review.entries[0].key}>
          {(review) => <DropSheet review={review()} computer={hostName()} title={sessionTitle()} />}
        </Each>

        <If when={moving() !== null}>
          <MoveToGroupSheet
            rootId={rootId}
            hostName={hostName()}
            sessionId={sessionId}
            generation={moving()!}
            eligible={canMove}
            onClose={() => moving.set(null)}
          />
        </If>
        <If when={workSheetOpen() && isBaka() && props.active()}>
          <BakaWorkSheet
            rootId={rootId}
            groups={workGroups}
            onOpenMember={(_item, member) =>
              props.onFamily?.({ kind: 'member', rootId: member.rootId, id: member.sessionId })
            }
            onReference={(member, title) =>
              referenceTask({ id: member.sessionId, rootId: member.rootId, title })
            }
            onNewTask={
              platform.os === 'ios'
                ? (mode) => {
                    if (!props.active() || !isBaka() || !hostOnline()) return;
                    if (mode === 'delegate') {
                      if (composerAvailable() && !dictation.active() && !composing())
                        inputRef?.focus();
                    } else newDirectTaskOpen.set(true);
                  }
                : undefined
            }
            onClose={() => workSheetOpen.set(false)}
          />
        </If>
        <If when={newDirectTaskOpen()}>
          <NewChatSheet
            open={newDirectTaskOpen()}
            directTask={{ rootId, sessionId }}
            onClose={() => newDirectTaskOpen.set(false)}
            onCreated={(item) =>
              props.onFamily?.({ kind: 'member', rootId: item.rootId, id: item.session.id })
            }
          />
        </If>
        <If when={familyOpen() && familyEnabled()}>
          <ChatFamily
            rootId={rootId}
            session={session()}
            childrenCatalog={childrenCatalog}
            sides={canBranch() ? sideCatalog : undefined}
            onOpenSide={openContextSide}
            onOpen={(target) => {
              // The picker row disappears with its sheet. Only children have a card on this page.
              const child =
                target.kind === 'session' && target.session.parentSessionId === sessionId;
              props.onFamily!(target, child ? contextSource('family') : undefined);
            }}
            onClose={() => familyOpen.set(false)}
          />
        </If>
        <If when={canBranch() || sideDraft?.uncertain()}>
          <SideQuestionList
            open={sideList() !== null}
            title={
              sideList()?.kind === 'anchor'
                ? tr('Side questions ({count})', { count: sideRows()?.length ?? 0 })
                : tr('All Side Questions')
            }
            sessions={sideRows()}
            error={sideCatalog.error()}
            onClose={() => sideList.set(null)}
            onOpen={sideDraft ? undefined : openContextSide}
          />
        </If>

        <If when={thinkingOpen() && thinkingAvailable() && props.active()}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              pointerEvents: 'box-none',
            }}
          >
            <View
              testID="chat-thinking-backdrop"
              accessible={false}
              onPress={closeThinking}
              style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}
            />
            <View
              style={{
                position: 'absolute',
                left: left(),
                right: right(),
                bottom: composerHeight() + 6,
                marginBottom: keyboardHeight() > 0 ? 'env(keyboard-inset-height)' : insets().bottom,
                alignItems: 'center',
                pointerEvents: 'box-none',
              }}
            >
              <Each
                of={thinkingContext() === null ? [] : [thinkingContext()!]}
                key={(context) => context}
              >
                {(context) => (
                  <ThinkingSlider
                    stops={thinkingStops()}
                    value={thinkingLevel()}
                    disabled={modelLocked()}
                    maxHeight={Math.max(0, availableHeight() - composerHeight() - 12)}
                    horizontal={windowSize().width - left() - right() >= 560}
                    onChange={(level, phase) => void changeThinking(context(), level, phase)}
                    onClose={closeThinking}
                  />
                )}
              </Each>
            </View>
          </View>
        </If>

        <If when={tocOpen() && props.active()}>
          <TurnTocSheet
            entries={entries()}
            hasEarlier={hasMoreBefore()}
            busy={loadingEarlier() || ctrl.loading()}
            failed={ctrl.earlierFailed()}
            onEarlier={() => startEarlier(ctrl.earlierFailed())}
            onClose={() => tocOpen.set(false)}
            onJump={(key) => void jumpTo(key)}
          />
        </If>
        <If when={ctrl.isRoom() && roomSpace.pluginSpaceActive()}>
          <View
            style={{
              position: 'absolute',
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              backgroundColor: token('canvas'),
            }}
          >
            <IosRoomSpaceStage
              rootId={rootId}
              roomId={sessionId}
              space={roomSpace}
              active={props.active}
              roomTitle={sessionTitle()}
              onBack={props.onBack}
              onInfo={openDetails}
            />
          </View>
        </If>
        <If when={ctrl.isRoom() && roomSpace.spacesOpen() && props.active()}>
          <RoomSpacesSheet
            guest={false}
            layout={roomSpace.layout}
            activeSpaceId={() => roomSpace.activeBinding()?.id ?? ''}
            installedSpaces={roomSpace.installedSpaces}
            layoutError={roomSpace.layoutError}
            catalogError={roomSpace.catalogError}
            onRetry={roomSpace.openSpaces}
            escapedToChat={roomSpace.escapedFromPlugin}
            busy={roomSpace.busy}
            onSelectLocalSpace={() => roomSpace.returnToSpace()}
            onEscapeToChat={roomSpace.escapeToChat}
            onUpdateLayout={roomSpace.updateLayout}
            onClose={() => roomSpace.spacesOpen.set(false)}
          />
        </If>
        <If when={detailsOpen() && props.active() && ctrl.isRoom()}>
          <RoomInfoSheet
            ctrl={ctrl}
            item={props.item}
            invitesOnly={detailsOpen() === 'invites'}
            onClose={() => detailsOpen.set(null)}
            onJump={(id) => void jumpTo(id)}
            onOpenMember={(id) => {
              detailsOpen.set(null);
              props.onFamily?.({ kind: 'member', rootId, id });
            }}
            onFiles={() => {
              detailsOpen.set(null);
              openFiles();
            }}
          />
        </If>
        <If when={detailsOpen() && props.active() && !ctrl.isRoom()}>
          <ConversationSheet title={tr('Usage & Details')} onClose={() => detailsOpen.set(null)}>
            <Scroll
              contentStyle={{ paddingBottom: 'env(safe-area-inset-bottom)' }}
              testID="chat-details-scroll"
              style={{ flex: 1 }}
            >
              <ChatDetails
                usage={usage()}
                title={session().title}
                metrics={ctrl.observation()?.metrics ?? ctrl.lastObservation()?.metrics ?? null}
                cached={!ctrl.observation() && !!ctrl.lastObservation()}
              />
            </Scroll>
          </ConversationSheet>
        </If>

        <If when={picker() !== null}>
          <PromptTemplateSheet
            rootId={rootId}
            generation={picker()!.generation}
            canSend={canSendTemplate()}
            onInsert={insertFromPicker}
            onSend={sendTemplate}
            onClose={() => picker.set(null)}
          />
        </If>

        <If when={goalOpen()}>
          <GoalSheet goal={ctrl.goal} onClose={() => goalOpen.set(false)} />
        </If>

        <If when={quoteNote()}>
          {(editing) => (
            <QuoteNoteEditor
              reference={editing().quote.reference}
              onCancel={() => quoteNote.set(null)}
              onSave={(note) => {
                const current = editing();
                if (sideDraft && current.kind === 'edit') {
                  sideDraft.quotes.update((items) =>
                    updateQuoteNote(items, current.quote.id, note),
                  );
                } else if (!appendCommentedQuote(rootId, sessionId, current.quote, note)) return;
                quoteNote.set(null);
              }}
            />
          )}
        </If>

        <If when={composerSheet() === 'quotes' && !quoteNote()}>
          <ConversationSheet title={tr('Quote')} onClose={() => composerSheet.set(null)}>
            <Scroll
              testID="chat-quote-sheet-scroll"
              style={{ flex: 1 }}
              contentStyle={{ paddingHorizontal: spacing.pageX, paddingBottom: 24 }}
            >
              {quoteStrip(true)}
            </Scroll>
          </ConversationSheet>
        </If>

        <If when={attachments && composerSheet() === 'attachments'}>
          <ChatSheet
            title={attachmentLabel()}
            scrollId="chat-attachments-sheet-scroll"
            onClose={() => composerSheet.set(null)}
          >
            <AttachmentStrip composer={attachments!} onPreview={openDraftPreview} sheet />
          </ChatSheet>
        </If>

        <If when={props.active() && pendingSheet()}>
          <PendingSheet
            ctrl={ctrl}
            generation={generation()}
            editor={queueEditor}
            onClose={closePending}
          >
            {pendingDock(true)}
          </PendingSheet>
        </If>
        <If when={replyImage()}>
          {(rows) => (
            <ReplyImagePreview
              rows={rows()}
              zoomSource={replySource(rows()[0])}
              close={() => replyImage.set(null)}
            />
          )}
        </If>
        <If when={attachmentPreview.state() !== null}>
          <AttachmentPreviewModal
            preview={attachmentPreview}
            onShareFile={shareWorkspaceFile}
            exporting={exporting() !== null}
            draftAction={imageDraftAction()}
            markup={markupAction()}
            onRemove={
              attachmentPreview.state()?.request.draftKey === undefined
                ? undefined
                : removePreviewedDraft
            }
          />
        </If>
      </View>
    );
  }
}
