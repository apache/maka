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
  cleanup,
  computed,
  effect,
  fontScale,
  keyboardFrame,
  keymap,
  lifecycle,
  List,
  platform,
  reduceMotion,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
  windowSize,
  type Accessor,
  type InputRef,
  type JSX,
  type ListRef,
  type ViewRef,
  untracked,
} from 'nsh';
import { Input, MenuButton, NavPage, Sheet, TextView, type MenuButtonItem } from 'nsh/base';
import { InputAccessoryView } from 'nsh/mobile';
import {
  approvalControls,
  approvalDetail,
  approvalOutcome,
  interactionBadge,
  interactionTitle,
} from '../../approval';
import {
  hostQuery,
  type AgentHistoryChunk,
  type AgentInteractionRecord,
  type AgentObservation,
  type AgentRoomMessage,
  type AgentSession,
  type HistoryRowAddress,
} from '../../bridge';
import { approvalFeedback } from '../../ui/ApprovalCard';
import { TranscriptSkeleton } from '../../ui/Skeleton';
import { ThinkingMark, ShimmerText } from '../../ui/ThinkingMark';
import { QuestionForm } from '../../ui/QuestionForm';
import { currentLocale, formatCount, isThinkingLevel, thinkingLevelLabel, tr } from '../../locale';
import {
  appendDraftQuote,
  appendSideLink,
  assembleHistoryRows,
  backendKey,
  displayModelKey,
  clearDraftQuotes,
  coalesceHistoryRows,
  compareHistoryRows,
  conversationKey,
  draftQuote,
  createConversationController,
  getDraft,
  historyAddressKey,
  historyQuote,
  historyTurnKey,
  quoteLimit,
  removeDraftLink,
  removeDraftQuote,
  setDraft,
  type DraftQuote,
  type SideAnchor,
  type HistoryRow,
  type HistoryFence,
  type SendDelivery,
} from '../../state/chat';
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
import { hapticSelection } from '../../state/preferences';
import { watchSideQuestions, type ScopedSession } from '../../state/sessions';
import {
  createSideDraft,
  sideDraftAnchor,
  type SideDraftSource,
  type SideDraftRequest,
} from '../../state/sideQuestions';
import { spacing, type } from '../../theme/tokens';
import {
  Button,
  ActionButton,
  ApprovalCard,
  BannerNotice,
  glassSurfaceStyle,
  Icon,
  ScreenHeader,
  StatusDot,
} from '../../ui';

import { conversationImage, createAttachmentPreview } from '../../state/attachmentPreview';
import {
  createAttachmentComposer,
  isPreviewableImage,
  type DraftAttachment,
} from '../../state/attachments';
import { AttachmentPreviewModal } from './AttachmentPreviewModal';
import {
  AttachmentStrip,
  HistoryAttachments,
  type OnAttachmentPreview,
  UploadedAttachments,
  attachmentPickerItems,
  attachmentStripReserve,
} from './AttachmentStrip';
import {
  formatInlineMention,
  roomMemberId,
  roomMentionAt,
} from '../../../../workbench/app/roomMessage';
import { roomTailExposed } from '../../state/roomVisit';
import { roomReply, roomText, type RoomReply } from '../../state/roomDraft';
import type { RoomMember } from '../../state/sessions';
import { RoomInfoSheet } from './RoomInfoSheet';
import {
  memberName,
  PinnedBanner,
  RoomMentions,
  RoomReplyBar,
  RoomTranscriptItem,
} from './RoomMessage';
import { TurnTocSheet } from './TurnTocSheet';
import { ChatDetails } from './ChatDetails';
import { UserMessageBody } from './UserMessageBody';
import { PredictionRow } from './PredictionRow';
import { ThinkingSlider } from './ThinkingSlider';
import { navigationTriggers } from '../../../../../../plugins/agent/conversations/navigationTriggers';
import {
  completionToken,
  referenceEdit,
  validSelection,
  type Selection,
} from '../../../../../../plugins/agent/composer/ui/composerCompletionSyntax';
import { matchComposerCommand } from '../../../../workbench/app/composerCommands';
import { templateInsertion } from '../../state/promptTemplates';
import { PromptTemplateSheet } from './PromptTemplateSheet';
import { CommandSheet } from './CommandSheet';
import { DraftQuoteStrip, HistoryQuotes, MessageBody, ReplyActions } from './ChatQuotes';
import { ChatSheet } from './ChatSheet';
import { ChatContextLabel, GoalContinuation, GoalSheet } from './GoalSheet';
import { createDictation, DictationStatus } from './Dictation';
import { ComposerPendingDock, pendingDockLimits, type QueueEdit } from './ComposerPendingDock';
import { ChatFamily, type FamilyTarget } from './ChatFamily';
import { SideQuestionList } from './ChatSideQuestions';
import { watchRelatedSessions } from '../../state/sessions';

type ActivityEntry =
  | { kind: 'thinking'; key: string; text: string }
  | { kind: 'tool'; key: string; label?: string; isError: boolean }
  | ActivityBody;

type ActivityBody = { kind: 'body'; key: string; row: HistoryRow; projected: boolean };
type ActivitySummary = { thoughts: number; tools: number };

interface DisplayTurn {
  kind: 'agent';
  key: string;
  role: 'user' | 'assistant';
  activityKey: string;
  activity: HistoryRow[];
  bodies: HistoryRow[];
  folded?: AgentHistoryChunk;
  groups: AgentHistoryChunk[];
  quotes?: AgentHistoryChunk['quotes'];
  attachments?: {
    items: NonNullable<AgentHistoryChunk['attachments']>;
    position: HistoryRowAddress;
  };
  goalObjective?: string;
}

interface RoomTranscriptRow {
  kind: 'room';
  key: string;
  message: AgentRoomMessage;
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
    } else if (row.text) {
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

function groupHistoryTurns(chunks: readonly AgentHistoryChunk[]): DisplayTurn[] {
  const turns: DisplayTurn[] = [];
  let lastTurn: string | null = null;
  for (const row of assembleHistoryRows(chunks)) {
    const ch = row.first;
    if (ch.role === 'user' && !ch.work) {
      const origin = row.first.origin;
      const goal = origin?.kind === 'goal' ? origin : null;
      if (goal || row.text || ch.quotes?.length || ch.attachments?.length) {
        turns.push({
          kind: 'agent',
          key: row.key,
          role: 'user',
          activityKey: row.key,
          activity: [],
          groups: [],
          bodies: !goal && row.text ? [row] : [],
          quotes: goal ? undefined : ch.quotes,
          goalObjective: goal?.objective,
          attachments:
            !goal && ch.attachments?.length
              ? { items: ch.attachments, position: ch.position }
              : undefined,
        });
      }
      continue;
    }

    let target = turns.at(-1);
    const turn = historyTurnKey(ch);
    if (target?.role !== 'assistant' || lastTurn !== turn) {
      target = {
        kind: 'agent',
        key: row.key,
        role: 'assistant',
        activityKey: turn ?? row.key,
        activity: [],
        bodies: [],
        groups: [],
      };
      turns.push(target);
    }
    lastTurn = turn;
    if (ch.foldedWork) target.folded ??= ch;
    if (ch.work) target.groups.push(ch);
    else if (!ch.tool && ch.field !== 'thinking') {
      if (row.text) target.bodies.push(row);
    } else target.activity.push(row);
    // Use a surviving message as the list key even when older tools are
    // prepended to this group.
    if (target.bodies.length) target.key = target.bodies.at(-1)!.key;
  }
  return turns;
}

type ActivityRead = {
  generation: number;
  fingerprint: string;
  kind: 'loading' | 'failed' | 'ready';
  value?: HistoryRow[];
};

function CollapsibleActivity(props: {
  activity: readonly ActivityEntry[];
  live?: boolean;
  history?: {
    summary?: ActivitySummary;
    expanded: boolean;
    detail?: ActivityRead;
    onToggle: () => void;
    onRetry: () => void;
  };
  renderBody?: (entry: Accessor<ActivityBody>) => JSX.Element;
}) {
  const localExpanded = signal(false);
  const expanded = () => props.history?.expanded ?? localExpanded();
  const summary = computed(() =>
    props.history ? props.history.summary : summarizeActivity(props.activity),
  );

  const summaryText = () => {
    const counts = summary();
    const toolCount = counts?.tools ?? 0;
    const hasThink = (counts?.thoughts ?? 0) > 0;
    if (toolCount > 0 && hasThink) {
      return props.live
        ? tr('Thinking · {count, plural, one {# tool running} other {# tools running}}…', {
            count: toolCount,
          })
        : tr('Thought process · {count, plural, one {# tool} other {# tools}}', {
            count: toolCount,
          });
    }
    if (toolCount > 0) {
      return props.live
        ? tr('Running {count, plural, one {# tool} other {# tools}}…', { count: toolCount })
        : tr('Used {count, plural, one {# tool} other {# tools}}', { count: toolCount });
    }
    return props.live ? tr('Thinking…') : tr('Thought process');
  };

  return (
    <If when={props.live || summary()}>
      <View style={{ marginBottom: 8 }}>
        <View
          role="button"
          accessibilityLabel={summaryText()}
          onPress={() => {
            hapticSelection();
            if (props.history) props.history.onToggle();
            else localExpanded.update((value) => !value);
          }}
          class="active:opacity-70"
          style={{
            alignSelf: 'flex-start',
            minHeight: 32,
            paddingHorizontal: 10,
            paddingVertical: 5,
            borderRadius: 8,
            borderCurve: 'continuous',
            backgroundColor: token('inline-card'),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <If
            when={props.live}
            else={
              <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
                {summaryText()}
              </Text>
            }
          >
            <ThinkingMark size={14} />
            <ShimmerText text={summaryText()} style={type.footnote} surface="inline-card" />
          </If>
          <Icon
            name={expanded() ? 'chevronDown' : 'chevronRight'}
            color={token('tertiary-foreground')}
            size={13}
          />
        </View>

        <If when={expanded()}>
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
            <Each of={props.activity} key={(entry) => entry.key}>
              {(entry) => {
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
                        <Text
                          style={{
                            ...type.footnote,
                            color: token('muted-foreground'),
                            lineHeight: 19,
                            minWidth: 0,
                          }}
                        >
                          {thought().text}
                        </Text>
                      )}
                    </If>
                    <If when={tool()}>
                      {(tool) => (
                        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                          <StatusDot kind={tool().isError ? 'error' : 'online'} size={6} />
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
            </Each>
          </View>
        </If>
      </View>
    </If>
  );
}

function UserBubble(props: { children?: JSX.Element }) {
  return (
    <View style={{ alignItems: 'flex-end' }}>
      <View
        style={{
          maxWidth: '84%',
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

function InlineInteractionCard(props: {
  record: AgentInteractionRecord;
  hostName: string;
  sessionTitle: string;
  busy: boolean;
  accepted?: boolean;
  onRespond: (answer: Record<string, unknown>, kind: 'success' | 'warning') => void;
}) {
  const req = () => props.record.request;
  const request = req();
  if (request.kind === 'question') {
    return (
      <QuestionForm
        questions={request.questions}
        busy={props.busy}
        submit={(answer) => props.onRespond(answer, 'success')}
      />
    );
  }
  if (request.kind === 'form' || request.kind === 'system_permission') {
    return (
      <Text style={{ ...type.footnote, color: token('muted-foreground') }}>
        {tr('Review on Desktop')}
      </Text>
    );
  }

  const badge = () => interactionBadge(req().kind);
  const title = () => interactionTitle(req(), props.sessionTitle);

  const detail = () => approvalDetail(req());
  const controls = () => approvalControls(req());

  return (
    <View
      style={{
        marginVertical: 8,
        borderRadius: spacing.groupRadius,
        borderCurve: 'continuous',
        backgroundColor: token('inline-card'),
        overflow: 'hidden',
      }}
    >
      <ApprovalCard
        badge={badge()}
        inline
        accepted={props.accepted}
        sourceLine={savedHosts().length > 1 ? props.hostName + ' · ' + props.sessionTitle : ''}
        title={title()}
        detail={[detail().command, detail().permissions].filter(Boolean).join('\n')}
        monospaceDetail={!detail().permissions}
        busy={props.busy}
        allowLabel={controls().primary?.label}
        denyLabel={tr('Deny')}
        onAllow={
          controls().primary
            ? () => props.onRespond(controls().primary!.answer, 'success')
            : undefined
        }
        onDeny={controls().deny ? () => props.onRespond(controls().deny!, 'warning') : undefined}
        onAllowSession={
          controls().session ? () => props.onRespond(controls().session!, 'success') : undefined
        }
      />
    </View>
  );
}

export function ChatScreen(
  props: {
    item: ScopedSession;
    backToChat?: boolean;
    active: Accessor<boolean>;
    onBack: () => void;
  } & (
    | {
        mainChat?: ScopedSession;
        onFamily: (target: FamilyTarget) => void;
        onOpenProjectFiles: (item: ScopedSession) => void;
        onAskSideQuestion: (request: SideDraftRequest) => void;
        onOpenSideQuestion: (main: ScopedSession, session: AgentSession) => void;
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
        onFamily?: never;
        onOpenProjectFiles?: never;
        onAskSideQuestion?: never;
        onOpenSideQuestion?: never;
      }
  ),
) {
  const rootId = props.item.rootId;
  const sessionId = props.item.session.id;
  const pending = props.pendingSide;
  const sideDraft =
    pending &&
    createSideDraft(pending.request, props.active, pending.onConnectionChanged, pending.onForked);
  const ctrl = createConversationController(rootId, props.item.session, props.active, !pending);
  const feedback = approvalFeedback<{
    record: AgentInteractionRecord;
    index: number;
    accepted: boolean;
  }>();
  const inlineInteractions = () => {
    const pending = ctrl.pendingInteractions();
    const settled = feedback.outcome();
    if (!settled || pending.some(({ requestId }) => requestId === settled.record.requestId))
      return pending;
    const rows = [...pending];
    rows.splice(settled.index, 0, settled.record);
    return rows;
  };

  const goalOpen = signal(false);
  effect(() => {
    if (!props.active()) goalOpen.set(false);
  });
  const atBottom = signal(true);
  const queueExpanded = signal(false);
  const composerSheet = signal<'quotes' | 'pending' | 'attachments' | null>(null);
  const openQueue = () => {
    queueExpanded.set(true);
    composerSheet.set('pending');
  };
  const followLatest = signal(!ctrl.isRoom());
  const transcriptRef = signal<ListRef | undefined>(undefined);
  let pagingDrag: number | undefined;
  let transcriptCanScroll = false;
  let inputRef: InputRef | undefined;
  let openedTranscript = false;

  const session = () => ctrl.observation()?.session ?? props.item.session;
  const side = () => !!session().branch?.side;
  const familyEnabled = computed(
    () => !pending && !ctrl.isRoom() && props.active() && activeHostInfo(rootId) != null,
  );
  const childrenCatalog = watchRelatedSessions(rootId, sessionId, familyEnabled, 'children');
  const familyAvailable = computed(
    () =>
      familyEnabled() &&
      Boolean(
        session().parentSessionId || childrenCatalog.sessions()?.length || childrenCatalog.error(),
      ),
  );
  const familyOpen = signal(false);
  const sessionTitle = () => (sideDraft ? tr('Side Question') : session().title);
  const hostName = () => hostById(rootId)?.hostName ?? props.item.hostName;
  const subtitleLine = () => {
    if (ctrl.forking()) return tr('Creating fork…');
    const main = pending?.request.main ?? props.mainChat;
    if (main) return tr('Side Question · {title}', { title: main.session.title });
    if (side()) return tr('Side Question');
    const workspace =
      session().workspace?.path?.split('/').filter(Boolean).pop() || tr('Default workspace');
    return savedHosts().length > 1 ? hostName() + ' · ' + workspace : workspace;
  };
  const accessoryId = 'maka-chat-accessory:' + conversationKey(rootId, sessionId);
  const turns = computed(() => groupHistoryTurns(ctrl.chunks()));
  const hasMoreBefore = ctrl.hasMoreBefore;
  const transcript = computed<readonly (DisplayTurn | RoomTranscriptRow)[]>(() =>
    ctrl.isRoom()
      ? ctrl.roomMessages().map((message) => ({ kind: 'room' as const, key: message.id, message }))
      : turns(),
  );
  const isRunning = () => ctrl.runTarget() !== null;
  const hostOnline = () => isHostConnected(rootId);
  const canReconnect = () => !hostOnline() && !hostConnectionProgress(rootId);
  const draft = () => getDraft(rootId, sessionId);
  const quotes = () => (sideDraft ? sideDraft.quotes() : draft().quotes);
  const links = () => (sideDraft ? [] : draft().links);
  const composerText = () => (sideDraft ? sideDraft.text() : draft().input.text);
  const editComposer = (text: string) =>
    sideDraft ? sideDraft.text.set(text) : setDraft(rootId, sessionId, text);
  const quoteLimitReached = () => quotes().length >= quoteLimit;
  const composing = signal(false);
  const hasContent = () => ctrl.hasDraftEdits() || composing();
  const generation = computed(() => activeHostInfo(rootId)?.generation);
  const dictation = createDictation(
    () =>
      props.active() && !sideDraft && !ctrl.isRoom() && !ctrl.sending() ? generation() : undefined,
    (text) => {
      inputRef?.commitComposition();
      inputRef?.command('appendParagraph', text);
    },
    showToast,
  );
  const hasChatSettings = () =>
    !sideDraft && !ctrl.isRoom() && activeHostInfo(rootId)?.endpoints.includes('settings');
  type PickerKind = 'commands' | 'templates';
  const pickerBlocked = (kind: PickerKind) =>
    composing() || (kind === 'templates' && (!hasChatSettings() || dictation.active()));
  const picker = signal<{
    kind: PickerKind;
    source: string;
    range: Selection;
    query: string;
    generation: number;
  } | null>(null);
  const attachments = sideDraft
    ? undefined
    : createAttachmentComposer(rootId, sessionId, props.active, generation);
  const composerAvailable = () => props.active() && picker() === null && !attachments?.picking();
  const caret = signal<Selection | undefined>(undefined);
  const mention = computed(() => {
    if (!ctrl.isRoom() || composing()) return null;
    const text = composerText();
    const range = caret();
    return range && validSelection(text, range) ? roomMentionAt(text, range) : null;
  });
  const members = computed(
    () => new Map(ctrl.roomState()?.members.map((member) => [roomMemberId(member), member])),
  );
  const mentionChoices = computed(() => {
    const query = mention()?.query.toLowerCase();
    if (query == null) return [];
    return [...members().values()].filter(
      (member) =>
        !member.unavailable &&
        !member.archived &&
        (memberName(member).toLowerCase().includes(query) ||
          member.roleName?.toLowerCase().includes(query)),
    );
  });
  const pickMention = (member: RoomMember) => {
    const range = mention();
    if (!range) return;
    inputRef?.focus();
    inputRef?.setSelection(range.start, range.end);
    inputRef?.insertText(formatInlineMention(roomMemberId(member), member.title));
  };
  const pins = computed(
    () => ctrl.roomState()?.pinned.filter((message) => message.deletedAt == null) ?? [],
  );
  const pinIds = computed(() => new Set(pins().map((pin) => pin.id)));
  const byId = computed(() => {
    const messages = new Map<string, AgentRoomMessage>();
    for (const message of pins()) messages.set(message.id, message);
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
    if (!reply || (!reply.sender && byId().get(reply.id)?.author.kind !== 'human'))
      return tr('Reply');
    const member = reply.sender && members().get(reply.sender);
    return member ? memberName(member) : reply.sender ? tr('Agent') : tr('You');
  };
  const roomDisabled = () => !hostOnline() || ctrl.roomBusy() || session().archived;
  const startReply = (message: AgentRoomMessage) => {
    ctrl.replyTo(message);
    inputRef?.focus();
  };
  effect(() => {
    const target = picker();
    if (target && (!props.active() || target.generation !== generation())) picker.set(null);
  });
  const openPicker = (kind: PickerKind) => {
    const connection = generation();
    if (!props.active() || connection === undefined || pickerBlocked(kind)) return;
    const source = composerText();
    const end = source.length;
    const selection = caret();
    const range = selection && validSelection(source, selection) ? selection : { start: end, end };
    const token = kind === 'commands' ? completionToken(source, range) : null;
    picker.set({
      kind,
      source,
      range,
      query: token && token.kind !== 'file' ? token.query : '',
      generation: connection,
    });
    inputRef?.blur();
  };
  const composerCommands = () => [
    { trigger: navigationTriggers.files, title: tr('Files'), run: openFiles },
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
      pickerBlocked(target.kind) ||
      !inputRef
    )
      return;
    const source = composerText();
    const end = source.length;
    const range = target.source === source ? target.range : { start: end, end };
    const token = target.kind === 'commands' ? completionToken(source, range) : null;
    const edit =
      target.kind === 'templates'
        ? templateInsertion(source, range, content)
        : referenceEdit(source, range, token?.kind === 'file' ? null : token, content);
    picker.set(null);
    inputRef.focus();
    inputRef.setSelection(edit.start, edit.end);
    inputRef.insertText(edit.text);
  };
  const canSendTemplate = () => !pickerBlocked('templates') && ctrl.canSendTemplate();
  const sendTemplate = (text: string) => {
    const target = picker();
    if (target?.kind !== 'templates' || target.generation !== generation() || !canSendTemplate())
      return;
    picker.set(null);
    void ctrl.sendTemplate(text).then((sent) => {
      if (sent && props.active()) scrollToBottom(false);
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
      inputRef?.blur();
      command.found.run();
      return;
    }
    if (sideDraft) void sideDraft.submit();
    else
      void ctrl.sendMessage(delivery, target).then((sent) => {
        if (sent && props.active()) scrollToBottom(false);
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

  const runActions = () => {
    const target = ctrl.runTarget();
    if (sideDraft || !target || ctrl.runControlBusy()) return null;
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

  const attachmentPreview = createAttachmentPreview(rootId, sessionId, props.active, generation);
  const openPreview = (request: Parameters<typeof attachmentPreview.open>[0]) => {
    inputRef?.blur();
    composerSheet.set(null);
    void attachmentPreview.open(request);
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
    open(info, source) {
      if (
        isPreviewableImage(info.mimeType) &&
        (source.kind === 'history' || source.kind === 'room')
      ) {
        const image = conversationImage(source, attachmentRows());
        if (image) openPreview(image);
      } else {
        openPreview({ info, location: { kind: 'remote', source } });
      }
    },
    duration: attachmentPreview.duration,
  };
  const openDraftPreview = (item: DraftAttachment) => {
    const draft = { info: item.info, draftKey: item.key };
    if (item.local) {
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
  const removePreviewedDraft = () => {
    const key = attachmentPreview.state()?.request.draftKey;
    if (key === undefined) return;
    attachmentPreview.close();
    attachments?.remove(key);
  };
  const attachmentCount = () => attachments?.items().length ?? 0;
  const attachmentFailed = () =>
    attachments
      ?.items()
      .some(
        (item) =>
          item.kind === 'failed' || item.kind === 'encodeFailed' || item.kind === 'captureFailed',
      ) ?? false;
  const attachmentLabel = () =>
    tr(attachmentFailed() ? 'Attachments ({count}) · Upload failed' : 'Attachments ({count})', {
      count: attachmentCount(),
    });
  const canBranch = computed(
    () =>
      !sideDraft && generation() != null && session().kind === 'agent' && !ctrl.isRoom() && !side(),
  );
  const canFork = () => canBranch() && !!ctrl.nonBotSession();
  const forkDisabled = () => ctrl.forking() || !!ctrl.selectingModel();
  const fork = (anchor: SideAnchor | null) => {
    if (!canFork() || forkDisabled() || !props.onFamily) return;
    inputRef?.blur();
    void ctrl.fork(
      anchor ? { kind: 'through_source_turn', position: anchor.position } : { kind: 'end' },
      (session) => props.onFamily?.({ kind: 'session', session }),
    );
  };
  const rowAnchor = (row: HistoryRow): SideAnchor | undefined => {
    const body = row.first;
    if (
      body.position &&
      body.role === 'assistant' &&
      body.field === 'body' &&
      !body.sourceCitation &&
      (body.finalOutput || body.position.kind !== 'live')
    )
      return { position: body.position, order: body.order };
  };
  const replyAnchor = (rows: readonly HistoryRow[]) => {
    const row = rows.findLast((row) => rowAnchor(row));
    return row && rowAnchor(row);
  };
  const quoteMessage = (row: HistoryRow, text: string, combined?: readonly HistoryRow[]) => {
    if (ctrl.isRoom()) return false;
    const reference = historyQuote(row, text);
    const anchor = combined
      ? combined.every(rowAnchor)
        ? replyAnchor(combined)
        : undefined
      : rowAnchor(row);
    if (combined) reference.sourceMessageId = undefined;
    if (!appendDraftQuote(rootId, sessionId, row.key, reference, anchor)) return false;
    hapticSelection();
    inputRef?.blur();
    return true;
  };
  const sideCatalog = pending?.request.catalog ?? watchSideQuestions(props.item, canBranch);
  const traySource = { kind: 'tray' } as const;
  const canAskFromTray = computed(() => canBranch() && !!sideDraftAnchor(traySource, quotes()));
  const askSide = (source: SideDraftSource, selected?: DraftQuote) => {
    const connection = generation();
    if (!canBranch() || connection == null || !props.onAskSideQuestion) return false;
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
        { kind: 'row', anchor },
        selection ? draftQuote(row.key, historyQuote(row, selection), anchor) : undefined,
      )
    );
  };
  const forkReply = (rows: readonly HistoryRow[]) => {
    const anchor = replyAnchor(rows);
    return anchor ? { disabled: forkDisabled(), onPress: () => fork(anchor) } : undefined;
  };
  const askAboutReply = (rows: readonly HistoryRow[]) => {
    const anchor = replyAnchor(rows);
    if (anchor) askSide({ kind: 'row', anchor });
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
  const openSide = (sideSession: AgentSession) => {
    sideList.set(null);
    inputRef?.blur();
    props.onOpenSideQuestion?.({ ...props.item, session: session() }, sideSession);
  };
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
  const liveActivity = computed<ActivityEntry[]>(() =>
    ctrl
      .livePreview()
      .activity.map((entry) =>
        entry.kind === 'thinking'
          ? entry
          : { kind: 'tool', key: entry.key, label: entry.tool.name, isError: false },
      ),
  );

  const availableHeight = signal(windowSize().height);
  const hasReferences = () => !ctrl.isRoom() && !!(quotes().length || links().length);
  const queueEditor = signal<QueueEdit | null>(null);
  const hasQueueDock = () => !!(ctrl.queuedMessages().length || queueEditor() || ctrl.queueError());
  const hasDeliveryDock = () => !!(ctrl.pendingSends().length || ctrl.steeringMessages().length);
  const composerInputHeight = () => Math.max(30, type.body.lineHeight * fontScale() + 8);
  // Three lines on a short screen leave the attachment strip and the last reply visible.
  const inputLimit = () => Math.max(composerInputHeight(), availableHeight() < 320 ? 72 : 116);
  // Leave room for the input at full height, context and at least two lines of transcript.
  // On short pages the secondary controls move into a menu, not on top of the reader.
  const compact = computed(
    () =>
      availableHeight() <
      inputLimit() +
        112 +
        (attachmentCount() ? attachmentStripReserve() : 0) +
        (hasReferences() ? (canAskFromTray() ? 148 : 104) : 0) +
        // Reserve the expanded dock too, so opening it cannot change the mode.
        (hasQueueDock() && !sideDraft ? pendingDockLimits.queue : 0) +
        (hasDeliveryDock() && !sideDraft ? pendingDockLimits.delivery : 0) +
        (hasLivePreview() ? 44 : 0),
  );

  const backend = ctrl.selectedBackend;
  const selectedModelKey = () => {
    const selected = backend();
    return selected && displayModelKey(selected);
  };
  const selectedModel = computed(() => {
    const key = selectedModelKey();
    return ctrl
      .models()
      .find(
        ({ selection, aliases }) =>
          displayModelKey(selection) === key ||
          aliases?.some((alias) => displayModelKey(alias) === key),
      );
  });
  const modelLocked = () =>
    !hostOnline() || !!ctrl.selectingModel() || ctrl.sending() || ctrl.continueRequestBusy();
  const currentModelLabel = () => {
    const selected = backend();
    return (
      selectedModel()?.label ??
      (selected?.kind === 'model'
        ? selected.modelId
        : (selected?.selection.settings.model ?? selected?.selection.executor ?? tr('Default')))
    );
  };
  const modelMenuItems = (): MenuButtonItem[] =>
    ctrl.models().map((model) => ({
      id: backendKey(model.selection),
      label: model.label,
      checked: model === selectedModel(),
      singleSelection: true,
    }));
  const handleSelectModel = async (id: string) => {
    if (!props.active() || ctrl.isRoom() || modelLocked()) return;
    const match = ctrl.models().find((model) => backendKey(model.selection) === id);
    if (match && match !== selectedModel()) {
      closeThinking();
      if (await ctrl.selectModel(match.selection)) hapticSelection();
    }
  };

  const levels = computed(() => {
    if (sideDraft || ctrl.isRoom() || !backend()) return [];
    const supported = selectedModel()?.thinkingLevels ?? [];
    return backend()?.kind === 'model' ? supported.filter(isThinkingLevel) : supported;
  });
  const confirmedThinking = () => {
    const selected = backend();
    const choice = selectedModel();
    if (!selected || !choice) return null;
    const alias = choice.aliases?.find(
      (candidate) => displayModelKey(candidate) === selectedModelKey(),
    );
    return (
      (selected.kind === 'model'
        ? selected.thinkingLevel
        : (selected.selection.settings.thinkingLevel ??
          (alias?.kind === 'executor' ? alias.selection.settings.thinkingLevel : null))) ?? null
    );
  };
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
    return value && value.context === thinkingContext() ? value.level : confirmedThinking();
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
  const previewThinking = (context: string, level: string | null) => {
    if (!canEditThinking(context) || level === thinkingLevel()) return;
    preview.set({ level, context, saving: false });
    hapticSelection();
  };
  const commitThinking = async (context: string, level: string | null) => {
    if (!canEditThinking(context)) return;
    if (level === confirmedThinking()) {
      preview.set(null);
      return;
    }
    const selected = backend()!;
    const canonical = selectedModel()!.selection;
    previewThinking(context, level);
    const pending: ThinkingPreview = { level, context, saving: true };
    preview.set(pending);
    try {
      if (selected.kind === 'model' && (level === null || isThinkingLevel(level))) {
        const { thinkingLevel: _, ...model } = selected;
        await ctrl.selectModel(level === null ? model : { ...model, thinkingLevel: level });
      } else if (canonical.kind === 'executor') {
        const {
          executor,
          settings: { thinkingLevel: _, ...settings },
        } = canonical.selection;
        await ctrl.selectModel({
          kind: 'executor',
          selection: {
            executor,
            settings: { ...settings, ...(level !== null && { thinkingLevel: level }) },
          },
        });
      }
    } finally {
      if (preview() === pending) preview.set(null);
    }
  };

  const detailsOpen = signal(false);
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
  const openDetails = () => {
    if (!props.active()) return;
    closeThinking();
    detailsOpen.set(true);
    if (!ctrl.isRoom()) void ctrl.refreshDetails();
  };
  effect(() => {
    if (!props.active()) {
      detailsOpen.set(false);
      tocOpen.set(false);
    }
  });

  const scrollToBottom = (animated = true) => {
    openedTranscript = true;
    ctrl.leaveRoomWindow();
    followLatest.set(true);
    transcriptRef()?.scrollToEnd({ animated });
    atBottom.set(true);
  };

  const jumpTo = async (key: string, page = false) => {
    if (ctrl.isRoom()) openedTranscript = true;
    detailsOpen.set(false);
    tocOpen.set(false);
    pagingDrag = undefined;
    const find = () => transcript().findIndex((item) => item.key === key);
    let index = page ? -1 : find();
    const replace = index < 0;
    if (replace) {
      if (!ctrl.isRoom() || !(await ctrl.openRoomWindow(key))) return;
      index = find();
    }
    if (index < 0 || !props.active()) return;
    followLatest.set(false);
    transcriptRef()?.scrollToIndex({
      index,
      viewPosition: 0,
      animated: !replace && !reduceMotion(),
    });
  };
  const startEarlier = (retry = false) => {
    if (
      !props.active() ||
      ctrl.loading() ||
      !!ctrl.roomWindow() ||
      !hasMoreBefore() ||
      ctrl.loadingEarlier() ||
      ctrl.earlierFailed() !== retry
    )
      return;
    pagingDrag = undefined;
    const restoreShortTail = !transcriptCanScroll && followLatest();
    const connection = generation();
    followLatest.set(false);
    void ctrl.loadEarlier(retry).then(async () => {
      if (!restoreShortTail || !props.active() || generation() !== connection) return;
      const position = await transcriptRef()?.measureScrollPosition();
      if (
        props.active() &&
        generation() === connection &&
        !ctrl.loadingEarlier() &&
        !transcriptCanScroll &&
        (!position || (position.index === 0 && position.offset <= 1))
      ) {
        followLatest.set(true);
      }
    });
  };
  const loadEarlierFromDrag = () => {
    if (props.active() && pagingDrag !== undefined && pagingDrag === generation()) startEarlier();
  };

  const roomVisit = signal<{ generation: number; target?: string }>();
  const roomForeground = () => props.active() && lifecycle() === 'active' && !isPairingModalOpen();
  const visitingRoom = computed(() => props.active() && lifecycle() !== 'background');
  effect(() => {
    if (!ctrl.isRoom()) {
      if (!openedTranscript && ctrl.historyLoaded()) scrollToBottom(false);
      return;
    }
    const connection = generation();
    if (connection === undefined || !visitingRoom()) return;
    let live = true;
    cleanup(() => {
      live = false;
      roomVisit.set(undefined);
    });
    const mayPlace = () =>
      live && !openedTranscript && roomForeground() && generation() === connection;
    void untracked(async () => {
      try {
        const plan = await ctrl.beginRoomVisit(connection, mayPlace);
        if (!live || generation() !== connection) return;
        if (plan) {
          const target = plan.kind === 'none' ? undefined : plan.target;
          roomVisit.set({ generation: connection, target });
          if (plan.kind === 'place' && mayPlace()) {
            const index = transcript().findIndex((row) => row.key === target);
            if (index >= 0) {
              openedTranscript = true;
              followLatest.set(false);
              // Native List clamps the 80 pt reading offset to the end as rows measure.
              transcriptRef()?.scrollToIndex({ index, viewOffset: 80, animated: false });
            }
          }
        }
      } catch (cause) {
        if (live) console.warn('Could not locate the Room read position', cause);
      }
      if (mayPlace() && ctrl.historyLoaded()) scrollToBottom(false);
    });
  });

  const expandedUserMessages = signal<ReadonlySet<string>>(new Set());
  const toggleUserMessage = (key: string) =>
    expandedUserMessages.update((previous) => {
      const next = new Set(previous);
      if (!next.delete(key)) next.add(key);
      return next;
    });
  const expandedTurns = signal<ReadonlySet<string>>(new Set());
  const activityReads = signal<Record<string, ActivityRead | undefined>>({});
  const turnPages = new Map<
    string,
    {
      generation: number;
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
  const readFoldedTurn = (anchor: AgentHistoryChunk, fence: HistoryFence) => {
    const key = anchor.runId ?? historyAddressKey(anchor.position);
    const existing = turnPages.get(key);
    if (existing?.generation === fence.generation) return existing.read;
    const read = ctrl.readHistoryDetail(anchor, 'turn', fence, () => true);
    const entry = { generation: fence.generation, read };
    turnPages.set(key, entry);
    const forget = () => {
      if (turnPages.get(key) === entry) turnPages.delete(key);
    };
    void read.then((rows) => {
      if (!rows) forget();
    }, forget);
    return read;
  };
  const fullReply = async (anchor: AgentHistoryChunk) => {
    const fence = liveFence();
    if (!fence) return;
    const rows = await readFoldedTurn(anchor, fence);
    if (!rows || liveFence()?.generation !== fence.generation) return;
    return assembleHistoryRows(rows).filter(
      ({ first, text }) =>
        text && !first.work && !first.tool && first.role !== 'user' && first.field === 'body',
    );
  };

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
    hapticSelection();
    props.onOpenProjectFiles?.({
      ...props.item,
      session: ctrl.observation()?.session ?? props.item.session,
    });
  };

  const AssistantBody = (props: { row: HistoryRow; projected: boolean }) => (
    <View style={{ gap: 2 }}>
      <MessageBody
        rootId={rootId}
        row={props.row}
        onPreviewImage={(id) =>
          openPreview({ location: { kind: 'remote', source: { kind: 'artifact', id } } })
        }
        limitReached={quoteLimitReached()}
        onQuote={quoteMessage}
        onAskSide={props.projected && canBranch() && rowAnchor(props.row) ? askAboutRow : undefined}
      />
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
            onPress={() =>
              items().length === 1
                ? openSide(items()[0])
                : sideList.set({
                    kind: 'anchor',
                    key: historyAddressKey(props.row.first.position),
                  })
            }
          >
            <View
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

  const AgentTranscriptItem = (props: { turn: DisplayTurn }) => {
    const detail = () => activityDetail(props.turn.activityKey);
    const expanded = () => expandedTurns().has(props.turn.activityKey);
    const bodies = computed(() =>
      expanded()
        ? splitActivityBodies(props.turn, detail()?.value)
        : { middle: [], tail: props.turn.bodies },
    );
    const activity = computed(() =>
      orderedActivity(props.turn, detail()?.value, bodies().middle, bodies().tail),
    );
    return (
      <If
        when={props.turn.role === 'user'}
        else={
          <View style={{ width: '100%', gap: 4 }}>
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>Maka</Text>
            <CollapsibleActivity
              activity={activity()}
              history={{
                summary: historyActivitySummary(props.turn),
                expanded: expanded(),
                detail: detail(),
                onToggle: () => toggleActivity(props.turn.activityKey),
                onRetry: () => retryActivity(props.turn.activityKey),
              }}
              renderBody={(entry) => (
                <AssistantBody row={entry().row} projected={entry().projected} />
              )}
            />
            <Each of={bodies().tail} key={(row) => row.key}>
              {(row) => <AssistantBody row={row()} projected />}
            </Each>
            <If
              when={
                props.turn.bodies.length && (!hasMoreBefore() || props.turn.key !== turns()[0]?.key)
              }
            >
              <ReplyActions
                bodies={props.turn.bodies}
                loadBodies={props.turn.folded ? () => fullReply(props.turn.folded!) : undefined}
                limitReached={quoteLimitReached()}
                onQuote={quoteMessage}
                fork={canFork() ? forkReply(props.turn.bodies) : undefined}
                onAskSide={
                  canBranch() && replyAnchor(props.turn.bodies)
                    ? () => askAboutReply(props.turn.bodies)
                    : undefined
                }
              />
            </If>
          </View>
        }
      >
        <UserBubble>
          <HistoryQuotes quotes={props.turn.quotes ?? []} />
          <Each of={props.turn.bodies} key={(row) => row.key}>
            {(row) => (
              <UserMessageBody
                text={() => row().text}
                expanded={expandedUserMessages().has(props.turn.key)}
                onToggle={() => toggleUserMessage(props.turn.key)}
              >
                <MessageBody
                  rootId={rootId}
                  row={row()}
                  limitReached={quoteLimitReached()}
                  onQuote={quoteMessage}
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
              />
            )}
          </If>
        </UserBubble>
      </If>
    );
  };

  const canBringBack = () => !!props.mainChat && side();
  const bringBackLabel = () => tr('Bring to Main Draft');

  // NSH assigns new UIKit action IDs when this binding is replaced.
  const navigationMenu = computed(
    (): MenuButtonItem[] => {
      const count = ctrl.queuedMessages().length;
      const actions = runActions();
      return [
        { id: 'files', label: tr('Files & Changes'), icon: 'folder' },
        ...(familyAvailable()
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
          ? [{ id: 'usage', label: tr('Room info'), icon: 'info.circle' }]
          : [
              { id: 'turns', label: tr('Turns'), icon: 'list.bullet' },
              { id: 'usage', label: tr('Usage & Details'), icon: 'chart.bar' },
            ]),
        { id: 'refresh', label: tr('Refresh'), icon: 'arrow.clockwise' },
        ...(actions ? [actions.stop] : []),
      ];
    },
    { equals: (left, right) => JSON.stringify(left) === JSON.stringify(right) },
  );
  const selectNavigationAction = (id: string) => {
    if (!props.active()) return;
    switch (id) {
      case 'files':
        return openFiles();
      case 'family':
        if (familyAvailable()) familyOpen.set(true);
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
      case 'usage':
        return openDetails();
      case 'goal':
        if (ctrl.goal.showEntry()) {
          hapticSelection();
          goalOpen.set(true);
        }
        return;
      case 'refresh':
        void ctrl.refreshAll();
        void ctrl.goal.refresh();
        return;
      default:
        selectRunAction(id);
    }
  };
  // NavPage reapplies platform props by object identity, even when only the title was read again.
  const nativeHeader = computed(() => ({
    headerRightItems: sideDraft
      ? []
      : [
          ctrl.isRoom()
            ? { key: 'info', symbol: 'info.circle', label: tr('Room info'), onPress: openDetails }
            : { key: 'files', symbol: 'folder', label: tr('Files & Changes'), onPress: openFiles },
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
  const headerActions = () => (
    <View style={{ flexDirection: 'row', alignItems: 'center' }}>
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
      title={sessionTitle()}
      headerBackVisible={!sideDraft?.busy()}
      popOnBack={!sideDraft?.busy()}
      hidesBottomBarWhenPushed
      headerTransparent
      headerBackgroundOnScroll
      headerShadowVisible={false}
      ios={nativeHeader()}
      header={
        <ScreenHeader
          compact
          title={sessionTitle()}
          backLabel={sideDraft ? tr('Cancel') : props.backToChat ? tr('Back') : tr('Chats')}
          onBack={sideDraft?.busy() ? undefined : props.onBack}
          trailing={sideDraft ? undefined : headerActions()}
        />
      }
    >
      <ChatContent />
    </NavPage>
  );

  function ChatContent() {
    // The page scope includes a transparent UIKit bar, but not the in-flow fallback header.
    const insets = safeAreaInsets();
    const composerLayout = signal<{ compact: boolean; height: number } | undefined>(undefined);

    const composerRef = signal<ViewRef>();
    const lastViewable = signal<string>();
    const dragging = signal(false);
    const roomMenuOpen = signal(false);
    const readableTail = computed(() => {
      const visit = roomVisit();
      if (
        !visit ||
        !roomForeground() ||
        visit.generation !== generation() ||
        ctrl.roomWindow() ||
        ctrl.jumping() ||
        dragging() ||
        !atBottom() ||
        detailsOpen() ||
        roomMenuOpen() ||
        thinkingOpen() ||
        goalOpen() ||
        composerSheet() ||
        picker() ||
        attachments?.picking() ||
        attachmentPreview.state() ||
        !composerLayout()
      )
        return;
      const tail = ctrl.roomMessages().at(-1);
      return tail && lastViewable() === tail.id ? tail.id : undefined;
    });

    function RoomRow(props: { message: AgentRoomMessage }) {
      const row = signal<ViewRef>();
      effect(() => {
        const tail = readableTail();
        if (!tail || tail !== props.message.id) return;
        const connection = generation();
        const list = transcriptRef();
        const composer = composerRef();
        const cell = row();
        if (connection === undefined || !list || !composer || !cell) return;
        let live = true;
        // A transient viewability event during a jump is not evidence of reading.
        const timer = setTimeout(async () => {
          const [viewport, dock, frame] = await Promise.all([
            list.measure(),
            composer.measure(),
            cell.measure(),
          ]);
          if (
            !live ||
            !roomForeground() ||
            !viewport ||
            !dock ||
            !frame ||
            readableTail() !== tail ||
            frame.bounds.size.width <= 0 ||
            dock.bounds.size.height <= 0
          )
            return;
          if (
            roomTailExposed(
              viewport.pagePosition.y,
              Math.min(dock.pagePosition.y, viewport.pagePosition.y + viewport.bounds.size.height),
              frame.pagePosition.y,
              frame.bounds.size.height,
            )
          )
            void ctrl.markRoomRead(connection, tail);
        }, 400);
        cleanup(() => {
          live = false;
          clearTimeout(timer);
        });
      });
      return (
        <View ref={(ref) => row.set(ref)}>
          <If when={roomVisit()?.target === props.message.id}>
            <View
              style={{ flexDirection: 'row', alignItems: 'center', gap: 10, paddingBottom: 12 }}
            >
              <View style={{ flex: 1, height: 1, backgroundColor: token('separator') }} />
              <Text style={{ ...type.footnote, color: token('glass-accent') }}>
                {tr('New messages')}
              </Text>
              <View style={{ flex: 1, height: 1, backgroundColor: token('separator') }} />
            </View>
          </If>
          <RoomTranscriptItem
            rootId={rootId}
            message={props.message}
            members={members()}
            pinned={ctrl.roomState() ? pinIds().has(props.message.id) : !!props.message.pinned}
            disabled={roomDisabled()}
            reply={replyFor(props.message.replyTo)}
            replyName={replyName}
            onJump={(id) => void jumpTo(id)}
            onMenuChange={roomMenuOpen.set}
            onReply={startReply}
            change={(action) => void ctrl.changeRoom(action)}
            onPreview={openRemotePreview}
            expanded={expandedUserMessages().has(props.message.id)}
            onToggle={() => toggleUserMessage(props.message.id)}
          />
        </View>
      );
    }

    const transcriptGap = 16;
    const keyboardHeight = () => keyboardFrame().height;
    // The keyboard frame already covers the home indicator; the page's safe area doesn't change.
    const bottomInset = () => keyboardHeight() || insets().bottom;

    const showContext = () => !compact() && !keyboardHeight();
    const pageHeight = signal(windowSize().height);
    effect(() => availableHeight.set(pageHeight() - insets().top - bottomInset()));
    const left = () => Math.max(spacing.pageX, insets().left);
    const right = () => Math.max(spacing.pageX, insets().right);
    const queueCount = () => ctrl.queuedMessages().length;
    const hasPendingDock = () => !sideDraft && (hasQueueDock() || hasDeliveryDock());
    const pendingDockLabel = () =>
      queueCount() ? tr('Queued Messages ({count})', { count: queueCount() }) : tr('Pending');
    const showLatest = () =>
      !atBottom() && !ctrl.roomWindow() && (hasLivePreview() || !followLatest());
    const jumpToLatest = () => scrollToBottom(!reduceMotion());

    const iconOnlyAccessory = () => fontScale() >= 2 || windowSize().width - left() - right() < 320;
    const inlineDock = () => composerSheet() !== 'pending' && (!compact() || !!queueEditor());
    effect(() => {
      // A keyboard-only resize must not reparent the focused editor.
      // An actual rotation to a short page may move it to the sheet.
      if (queueEditor() && pageHeight() < 400 && composerSheet() === null)
        composerSheet.set('pending');
    });
    const bottomGap = () => (compact() ? 6 : 8);
    const composerMinHeight = () => Math.max(48, composerInputHeight() + 12);
    const composerHeight = () => {
      const measured = composerLayout();
      if (measured?.compact === compact()) return measured.height;
      return compact() ? composerMinHeight() + bottomGap() : 92;
    };
    // List keeps a gap even before its empty footer slot. Reuse that space on short pages.
    const tailGap = () =>
      compact() && !hasLivePreview() && !inlineInteractions().length ? 4 - transcriptGap : 8;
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
      const items = attachments ? attachmentPickerItems(!attachments.canPick()) : [];
      if (canReconnect() && primaryAction().kind !== 'reconnect')
        items.unshift({ id: 'reconnect', label: tr('Reconnect'), icon: 'arrow.clockwise' });
      if (hasChatSettings())
        items.push({
          id: 'templates',
          label: tr('Prompt templates'),
          icon: 'text.badge.plus',
          disabled: pickerBlocked('templates'),
        });
      if (!sideDraft && !ctrl.isRoom()) {
        if (primaryAction().kind !== 'dictate')
          items.push({
            id: 'dictate',
            label: tr('Dictate message'),
            icon: 'mic',
            disabled: !hostOnline() || composing() || ctrl.sending(),
          });
        items.push({
          id: 'commands',
          label: tr('Commands'),
          icon: 'command',
          disabled: !hostOnline() || pickerBlocked('commands'),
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
        ...(hasPendingDock() && !inlineDock()
          ? [{ id: 'pending', label: pendingDockLabel(), icon: 'tray' }]
          : []),
        ...(showLatest()
          ? [{ id: 'latest', label: tr('Scroll to latest'), icon: 'arrow.down' }]
          : []),
      ];
    };
    const quoteStrip = () => (
      <DraftQuoteStrip
        quotes={quotes()}
        links={links()}
        disabled={sideDraft?.busy()}
        onClearQuotes={() =>
          sideDraft ? sideDraft.quotes.set([]) : clearDraftQuotes(rootId, sessionId)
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
      if (manualHostConnection(rootId)) return { kind: 'reconnect' } as const;
      const run = ctrl.runTarget();
      if (dictation.active())
        return { kind: 'finish', enabled: dictation.recording()?.phase === 'listening' } as const;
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
        enabled: ctrl.canDeliver() && !composing(),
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
    const glyph = () => {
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
        case 'reconnect':
          return tr('Reconnect');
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
        (!hostOnline() && action.kind !== 'reconnect') ||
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
    const primaryButton = () => (
      <Button
        testID="chat-primary-action"
        hitSlop={4}
        accessibilityLabel={actionLabel()}
        disabled={disabled()}
        accessibilityState={{
          busy:
            primaryAction().kind === 'stopping' ||
            primaryAction().kind === 'continuing' ||
            (primaryAction().kind === 'finish' && disabled()),
        }}
        onPressDown={() => {
          pressedAt = revision;
        }}
        onPress={pressPrimary}
        activeStyle={{
          backgroundColor: token(
            glyph() === 'mic'
              ? 'glass-pressed-bg'
              : glyph() === 'stop'
                ? 'glass-destructive-pressed-bg'
                : 'glass-primary-pressed-bg',
          ),
        }}
        style={{
          width: 36,
          height: 36,
          borderRadius: 18,
          alignItems: 'center',
          justifyContent: 'center',
          flexShrink: 0,
          backgroundColor:
            glyph() === 'mic'
              ? 'transparent'
              : token(
                  disabled()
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
            disabled()
              ? 'glass-muted'
              : glyph() === 'mic'
                ? 'glass-foreground'
                : glyph() === 'stop'
                  ? 'glass-destructive'
                  : 'glass-primary-fg',
          )}
          size={glyph() === 'mic' ? 20 : 18}
          strokeWidth={2.3}
        />
      </Button>
    );

    const pendingDock = (inSheet: boolean) => (
      <ComposerPendingDock
        ctrl={ctrl}
        editor={queueEditor}
        inSheet={inSheet}
        expanded={queueExpanded()}
        onExpandedChange={queueExpanded.set}
        running={isRunning()}
        generation={generation()}
        onPreview={openRemotePreview}
        focusComposer={() => {
          composerSheet.set(null);
          inputRef?.focus();
        }}
      />
    );

    function ComposerSheet(props: {
      title: string;
      scrollId: string;
      onClose: () => void;
      editing?: boolean;
      details?: boolean;
      children: JSX.Element;
    }) {
      return (
        <Sheet
          open
          accessibilityLabel={props.title}
          detents={props.details ? ['large'] : undefined}
          closeOnSwipe={!props.editing}
          closeOnBackdropPress={!props.editing}
          closeOnEscape={!props.editing}
          onOpenChange={({ open }) => {
            if (!open) props.onClose();
          }}
          popupStyle={{
            backgroundColor: token('grouped-bg'),
            paddingTop: 8,
            paddingBottom: 8 + (props.details && !keyboardHeight() ? insets().bottom : 0),
            paddingLeft: left(),
            paddingRight: right(),
            // Sheet clears the keyboard inset for its children. Bound the
            // scrolling viewport using the owning page's keyboard frame.
            bottom: keyboardHeight() || undefined,
            maxHeight: Math.max(
              0,
              windowSize().height -
                insets().top -
                (props.details ? keyboardHeight() : bottomInset()),
            ),
          }}
        >
          <If when={props.details || !props.editing}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'flex-end',
                gap: 8,
                flexShrink: 0,
              }}
            >
              <If when={props.details}>
                <Text
                  style={{
                    ...type.headline,
                    flex: 1,
                    minWidth: 0,
                    numberOfLines: 2,
                    marginLeft: spacing.pageX,
                    color: token('foreground'),
                  }}
                >
                  {props.title}
                </Text>
              </If>
              <ActionButton
                title={tr('Done')}
                variant="glassQuiet"
                compact
                minHeight={spacing.rowMinHeight}
                disabled={props.editing}
                onPress={props.onClose}
              />
            </View>
          </If>
          <Scroll
            testID={props.scrollId}
            style={{ flexGrow: 1, flexShrink: 1, minHeight: 0 }}
            keyboardShouldPersistTaps="handled"
          >
            {props.children}
          </Scroll>
        </Sheet>
      );
    }

    return (
      <View
        onLayout={({ bounds }) => pageHeight.set(bounds.size.height)}
        style={{ flex: 1, backgroundColor: token('canvas') }}
      >
        <View style={{ paddingTop: insets().top, paddingLeft: left(), paddingRight: right() }}>
          <If when={ctrl.jumping()}>
            <Text style={{ ...type.footnote, textAlign: 'center', color: token('glass-muted') }}>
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
          <If when={!compact() && !ctrl.roomWindow() && pins().length}>
            <PinnedBanner
              pins={pins()}
              disabled={roomDisabled()}
              onJump={(id) => void jumpTo(id)}
              onUnpin={(messageId) => void ctrl.changeRoom({ kind: 'unpin', messageId })}
            />
          </If>
        </View>
        <List
          ref={(ref) => transcriptRef.set(ref)}
          testID="chat-transcript"
          each={transcript()}
          keyExtractor={(item) => item.key}
          estimatedItemSize={100}
          style={{ flex: 1 }}
          keyboardShouldPersistTaps="handled"
          maintainVisibleContentPosition={followLatest() ? { autoscrollToBottomThreshold: 64 } : {}}
          onViewableItemsChange={
            ctrl.isRoom()
              ? ({ viewableItems }) => lastViewable.set(viewableItems.at(-1)?.key)
              : undefined
          }
          onLoadMoreAtStart={loadEarlierFromDrag}
          loadMoreAtStartThreshold={0.2}
          onScrollDragStart={({ offset }) => {
            if (ctrl.isRoom()) {
              openedTranscript = true;
              dragging.set(true);
            }
            pagingDrag =
              ctrl.loading() || ctrl.loadingEarlier() || ctrl.earlierFailed()
                ? undefined
                : generation();
            // UIKit reports a drag even when a short transcript only bounces.
            if (offset.y <= 1 && !transcriptCanScroll) loadEarlierFromDrag();
          }}
          onScroll={({ offset, delta, size, contentSize }) => {
            transcriptCanScroll = contentSize.height - size.height > 1;
            const nearEnd = contentSize.height - offset.y - size.height <= 64;
            atBottom.set(nearEnd);
            if (ctrl.isRoom() && !openedTranscript) return;
            if (!transcriptCanScroll && !ctrl.loadingEarlier()) followLatest.set(true);
            if (delta.y < 0 && !nearEnd) followLatest.set(false);
            if (delta.y > 0 && nearEnd) followLatest.set(true);
            if (delta.y < 0 && offset.y <= size.height * 0.2) loadEarlierFromDrag();
          }}
          onScrollEnd={() => {
            dragging.set(false);
            pagingDrag = undefined;
          }}
          contentStyle={{
            paddingLeft: left(),
            paddingRight: right(),
            paddingTop: 8,
            paddingBottom: composerHeight() + bottomInset() + tailGap(),
            gap: transcriptGap,
          }}
          empty={
            <If
              when={
                !pending &&
                hostOnline() &&
                ctrl.loading() &&
                !ctrl.historyLoaded() &&
                !hasLivePreview() &&
                inlineInteractions().length === 0 &&
                !ctrl.error()
              }
            >
              <TranscriptSkeleton />
            </If>
          }
          header={
            <View style={{ gap: 8 }}>
              <View
                testID="chat-context"
                style={{
                  alignSelf: 'center',
                  maxWidth: '100%',
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 10,
                }}
              >
                <View accessible accessibilityLabel={hostStatusText(rootId)}>
                  <StatusDot kind={hostStatusKind(rootId)} size={7} />
                </View>
                <ChatContextLabel subtitle={subtitleLine()} goal={ctrl.goal.current()} />
              </View>
              <If when={ctrl.roomWindow()?.page.before}>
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
              <If when={!ctrl.roomWindow() && ctrl.loadingEarlier()}>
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
              <If when={!ctrl.roomWindow() && ctrl.earlierFailed() && hasMoreBefore()}>
                <View style={{ alignItems: 'center' }}>
                  <ActionButton
                    title={tr('Retry')}
                    variant="quiet"
                    compact
                    onPress={() => startEarlier(true)}
                  />
                </View>
              </If>
            </View>
          }
          footer={
            <View style={{ gap: 16 }}>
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
              <Each of={ctrl.roomWindow() ? [] : ctrl.optimisticSends()} key={(send) => send.id}>
                {(send) => {
                  const expanded = signal(false);
                  return (
                    <UserBubble>
                      <If when={send().draft.reply}>
                        {(reply) => (
                          <RoomReplyBar
                            reply={reply()}
                            name={replyName(reply())}
                            onJump={(id) => void jumpTo(id)}
                          />
                        )}
                      </If>
                      <HistoryQuotes
                        quotes={send().draft.quotes.map(({ reference }) => ({
                          text: reference.text,
                          label: reference.label ?? reference.source?.sessionName ?? null,
                          truncated: false,
                          ...(reference.note
                            ? { note: { text: reference.note, truncated: false } }
                            : {}),
                        }))}
                      />
                      <If when={send().draft.input.text}>
                        <UserMessageBody
                          text={() =>
                            ctrl.isRoom()
                              ? roomText(send().draft.input.text)
                              : send().draft.input.text
                          }
                          expanded={expanded()}
                          onToggle={() => expanded.update((value) => !value)}
                        />
                      </If>
                      <Each of={send().draft.links} key={(link) => link.id}>
                        {(link) => (
                          <Text style={{ ...type.body, color: token('primary') }}>
                            {link().title}
                          </Text>
                        )}
                      </Each>
                      <UploadedAttachments
                        items={send().draft.attachments}
                        onPreview={openRemotePreview}
                      />
                    </UserBubble>
                  );
                }}
              </Each>
              {/* Live Streaming Preview */}
              <If when={hasLivePreview()}>
                <View style={{ width: '100%', gap: 4 }}>
                  <CollapsibleActivity activity={liveActivity()} live />
                  <If when={ctrl.livePreview().body.trim().length > 0}>
                    <TextView
                      markdown={ctrl.livePreview().body}
                      classes={{ codeBlockHeader: 'px-3 text-foreground' }}
                      codeBlockActions={[{ id: 'copy', label: tr('Copy') }]}
                      selectable
                      styles={{
                        paragraph: { color: token('foreground'), fontSize: 16, lineHeight: 24 },
                      }}
                      onLinkPress={({ url }) => openChatLink(url, rootId)}
                    />
                  </If>
                </View>
              </If>

              {/* Inline Pending Approvals & Questions */}
              <Each of={inlineInteractions()} key={(rec) => rec.requestId}>
                {(rec, index) => (
                  <InlineInteractionCard
                    record={rec()}
                    hostName={hostName()}
                    sessionTitle={sessionTitle()}
                    accepted={
                      feedback.outcome()?.record.requestId === rec().requestId
                        ? feedback.outcome()?.accepted
                        : undefined
                    }
                    busy={Boolean(ctrl.busyInteractionIds()[rec().requestId])}
                    onRespond={async (answer) => {
                      const record = rec();
                      const position = index();
                      const result = await ctrl.respondInteraction(record.requestId, answer);
                      const accepted = approvalOutcome(result?.outcome);
                      if (accepted !== null) feedback.show({ record, index: position, accepted });
                    }}
                  />
                )}
              </Each>
            </View>
          }
        >
          {(item) => (
            <Each of={[item()]} key={(row) => row.key}>
              {(row) => (
                <If
                  when={row().kind === 'room'}
                  else={
                    <If
                      when={(row() as DisplayTurn).goalObjective !== undefined}
                      else={<AgentTranscriptItem turn={row() as DisplayTurn} />}
                    >
                      <GoalContinuation objective={(row() as DisplayTurn).goalObjective!} />
                    </If>
                  }
                >
                  <RoomRow message={(row() as RoomTranscriptRow).message} />
                </If>
              )}
            </Each>
          )}
        </List>

        <View
          ref={(ref) => composerRef.set(ref)}
          testID="chat-composer"
          ios={{
            scrollEdgeElement: transcriptRef()
              ? { scrollView: transcriptRef()!, edge: 'bottom' }
              : undefined,
          }}
          onLayout={({ bounds }) =>
            composerLayout.set({ compact: compact(), height: Math.ceil(bounds.size.height) })
          }
          style={{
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
            <RoomMentions members={mentionChoices()} onPick={pickMention} compact={compact()} />
          </If>
          <If when={hasChatSettings()}>
            <PredictionRow
              rootId={rootId}
              sessionId={sessionId}
              ctrl={ctrl}
              active={props.active()}
              occupied={hasContent() || dictation.active()}
              insert={editComposer}
            />
          </If>
          <If when={!compact() && showLatest()}>
            <View
              role="button"
              accessibilityLabel={tr('Scroll to latest')}
              hitSlop={2}
              onPress={jumpToLatest}
              activeStyle={{ backgroundColor: token('glass-action-pressed-bg') }}
              style={{
                ...glassSurfaceStyle(20, { interactive: true }),
                alignSelf: 'center',
                marginBottom: 8,
                width: 40,
                height: 40,
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Icon name="arrowDown" color={token('glass-foreground')} size={18} />
            </View>
          </If>

          <If when={inlineDock() && hasPendingDock()}>{pendingDock(false)}</If>
          <If when={!compact() && hasReferences()}>{quoteStrip()}</If>
          <If when={attachments && !compact() && attachmentCount()}>
            <AttachmentStrip composer={attachments!} onPreview={openDraftPreview} />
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
                accessibilityLabel={tr('Cancel dictation')}
                onPress={dictation.cancel}
                activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
                style={leadingButton()}
              >
                <Icon name="close" size={20} color={token('glass-foreground')} />
              </Button>
            </If>
            <If when={!dictation.active() && composerItems().length}>
              <MenuButton
                testID="chat-composer-actions"
                accessibilityLabel={
                  ctrl.isRoom() && !compact() && hostOnline()
                    ? tr('Add attachments')
                    : tr('Composer actions')
                }
                items={composerItems()}
                onSelect={({ id }) => {
                  if (!composerAvailable() || dictation.active()) return;
                  if (id === 'reconnect' && canReconnect()) void connectSavedHost(rootId);
                  else if (id === 'dictate') dictation.start();
                  else if (id === 'commands' || id === 'templates') openPicker(id);
                  else if (id === 'latest') jumpToLatest();
                  else if (id === 'quotes') composerSheet.set('quotes');
                  else if (id === 'attachments') composerSheet.set('attachments');
                  else if (id === 'photos' || id === 'camera' || id === 'files')
                    void attachments?.pick(id);
                  else if (id === 'pending') openQueue();
                }}
                activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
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
              testID="chat-composer-input"
              accessible={false}
              onPress={!sideDraft?.busy() ? () => inputRef?.focus() : undefined}
              style={{
                ...glassSurfaceStyle(24),
                ...(sideDraft && { borderColor: token('primary'), borderWidth: 1 }),
                flex: 1,
                minWidth: 0,
                minHeight: composerMinHeight(),
                paddingLeft: 16,
                paddingRight: 6,
                paddingVertical: 6,
              }}
            >
              <If when={dictation.recording()}>
                {(current) => <DictationStatus recording={current()} />}
              </If>
              <View style={{ flexDirection: 'row', alignItems: 'flex-end', gap: 6 }}>
                <If when={!showContext()}>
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
                  value={composerText()}
                  onSelectionChange={({ start, end }) => {
                    caret.set({ start, end });
                  }}
                  placeholder={
                    sideDraft
                      ? tr('Your question')
                      : isRunning() && !compact()
                        ? tr('Steer or message…')
                        : tr('Message…')
                  }
                  disabled={sideDraft?.busy()}
                  ios={sideDraft ? undefined : { inputAccessoryViewID: accessoryId }}
                  onFocus={bindComposerSend}
                  onBlur={() => {
                    unbindComposerSend();
                    closeThinking();
                  }}
                  onChange={({ value }) => editComposer(value)}
                  onCompositionChange={({ composing: active }) => composing.set(active)}
                  style={{
                    ...type.body,
                    color: token('glass-foreground'),
                    placeholderColor: token('glass-muted'),
                    backgroundColor: 'transparent',
                    flex: 1,
                    minWidth: 0,
                    alignSelf: 'center',
                    maxHeight: compact() ? composerInputHeight() : inputLimit(),
                  }}
                />
                <If when={composerMenu().length > 0}>
                  <MenuButton
                    testID="chat-send-options"
                    accessibilityLabel={tr('More')}
                    activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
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
        </View>

        <If when={!sideDraft}>
          <InputAccessoryView nativeID={accessoryId} style={{ backgroundColor: 'transparent' }}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'space-between',
                minHeight: 48,
                paddingLeft: left(),
                paddingRight: right(),
                gap: 8,
              }}
            >
              <If
                when={!ctrl.isRoom() && ctrl.models().length > 0}
                else={<View style={{ flex: 1 }} />}
              >
                <MenuButton
                  testID="chat-keyboard-model"
                  accessibilityLabel={tr('Select model')}
                  disabled={modelLocked()}
                  title={tr('Model')}
                  items={modelMenuItems()}
                  onSelect={({ id }) => handleSelectModel(id)}
                  // The native menu button covers its host, not the inset glass.
                  style={{ minWidth: 72, flexShrink: 1, paddingVertical: 4 }}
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
                      maxWidth: 210,
                    }}
                  >
                    <Icon name="sparkles" color={token('glass-foreground')} size={14} />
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
                  </View>
                </MenuButton>
              </If>

              <If when={canPickThinking()}>
                <View
                  role="button"
                  testID="chat-thinking-accessory"
                  accessibilityLabel={tr('Thinking level')}
                  accessibilityState={{ expanded: thinkingOpen() }}
                  disabled={thinkingDisabled()}
                  onPress={() => (thinkingOpen() ? closeThinking() : openThinking())}
                  hitSlop={{ top: 4, bottom: 4 }}
                  activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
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

              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <View
                  role="button"
                  accessibilityLabel={ctrl.isRoom() ? tr('Changes') : tr('Quote diff')}
                  hitSlop={{ top: 4, bottom: 4 }}
                  onPress={() => {
                    inputRef?.blur();
                    openFiles();
                  }}
                  activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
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

                <View
                  role="button"
                  accessibilityLabel={tr('Dismiss keyboard')}
                  hitSlop={4}
                  onPress={() => {
                    closeThinking();
                    inputRef?.blur();
                  }}
                  activeStyle={{ backgroundColor: token('glass-pressed-bg') }}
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

        <If when={familyOpen() && familyEnabled()}>
          <ChatFamily
            rootId={rootId}
            session={session()}
            childrenCatalog={childrenCatalog}
            onOpen={props.onFamily!}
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
            onOpen={sideDraft ? undefined : openSide}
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
                    onChange={(level) => previewThinking(context(), level)}
                    onCommit={(level) => commitThinking(context(), level)}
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
            busy={ctrl.loadingEarlier() || ctrl.loading()}
            failed={ctrl.earlierFailed()}
            onEarlier={() => startEarlier(ctrl.earlierFailed())}
            onClose={() => tocOpen.set(false)}
            onJump={(key) => void jumpTo(key)}
          />
        </If>
        <If when={detailsOpen() && props.active() && ctrl.isRoom()}>
          <RoomInfoSheet
            ctrl={ctrl}
            item={props.item}
            onClose={() => detailsOpen.set(false)}
            onJump={(id) => void jumpTo(id)}
            onFiles={() => {
              detailsOpen.set(false);
              openFiles();
            }}
          />
        </If>
        <If when={detailsOpen() && props.active() && !ctrl.isRoom()}>
          <ComposerSheet
            details
            title={tr('Usage & Details')}
            scrollId="chat-details-scroll"
            onClose={() => detailsOpen.set(false)}
          >
            <ChatDetails
              title={sessionTitle()}
              metrics={ctrl.lastObservation()?.metrics ?? null}
              cached={!ctrl.observation() && !!ctrl.lastObservation()}
            />
          </ComposerSheet>
        </If>

        <If when={picker()?.kind === 'templates'}>
          <PromptTemplateSheet
            rootId={rootId}
            generation={picker()!.generation}
            canSend={canSendTemplate()}
            onInsert={insertFromPicker}
            onSend={sendTemplate}
            onClose={() => picker.set(null)}
          />
        </If>

        <If when={picker()?.kind === 'commands'}>
          <CommandSheet
            rootId={rootId}
            sessionId={sessionId}
            initialQuery={picker()!.query}
            backend={ctrl.selectedBackend()}
            commands={composerCommands()}
            close={() => picker.set(null)}
            chooseSkill={insertFromPicker}
          />
        </If>

        <If when={goalOpen()}>
          <GoalSheet goal={ctrl.goal} onClose={() => goalOpen.set(false)} />
        </If>

        <If when={composerSheet() === 'quotes'}>
          <ChatSheet
            title={tr('Quote')}
            scrollId="chat-quote-sheet-scroll"
            onClose={() => composerSheet.set(null)}
          >
            {quoteStrip()}
          </ChatSheet>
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

        <If when={composerSheet() === 'pending'}>
          <ChatSheet
            title={tr('Pending')}
            scrollId="chat-pending-sheet-scroll"
            editing={!!queueEditor()}
            onClose={() => composerSheet.set(null)}
          >
            {pendingDock(true)}
          </ChatSheet>
        </If>
        <If when={attachmentPreview.state() !== null}>
          <AttachmentPreviewModal
            preview={attachmentPreview}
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
