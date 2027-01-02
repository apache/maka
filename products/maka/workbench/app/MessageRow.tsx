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

import { messageDateTime, messageTime } from './localDayClock';
import { isValidMessageTimestamp } from './messageTimeCore';
import { tr } from './locale';
import { CompactionDivider, NoteDivider } from './CompactionDivider';
import { cleanup, computed, effect, inputAction, signal, Text, untracked, View } from 'nsh';
import type { JSX, Signal } from 'nsh';
import { platform, reduceMotion } from 'nsh';
import { ContextMenu, TextView } from 'nsh/base';
import { createMessageMenu, type MessageMenu } from './messageMenu';
import { createMessageSelection, type MessageSelection } from './messageSelection';
import { isQuickQaSelectionAvailable } from './quickQaAvailability';
import { quickQaSelection } from './quickQaSelection';
import type { SideMark } from './sideQuestions';
import type { MessageSenders } from './messageSenders';
import { Icon } from './Icon';
import {
  activityMessage,
  hasTextPrefix,
  hidesActivityPreview,
  historyTurnKey,
  isReplyWithActions,
  messageBytes,
  messageKey,
  senderSession,
  type Row,
} from './history';
import type { ImportantReplies } from './importantReplies';
import type {
  HistoryQuote,
  MessageOrigin,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { InlineCitation } from './answerCitations';
import { MarkdownBody } from './MarkdownBody';
import type { SpecRetryControl } from './spec/session';
import {
  searchMatchBackground,
  splitHighlightRuns,
  type BindSearchHighlight,
  type PreviewSearchHighlighter,
} from './conversationFindCore';
import type { BindTextViewToc } from './turnToc';
import { SourceText } from './SourceText';
import { compactCopyInset, CompactReplyFooter, LocalMessageCopy } from './CompactReplyFooter';
import { replyDetails, replyMetrics } from './replyDetails';
import { SkillMessage, userMessagePresentation } from './SkillMessage';
import { isInvitationOnly } from './RoomInviteCard';
import { formatGuestAgentName } from './roomMessage';
import { UserMessageBody, userMessagePreviewText } from './UserMessageBody';
import { bakaUserMessagePreviewLines } from '../../../../plugins/shared/userMessagePreview';
import { useLiveMessageStyle } from './roomMotion';
import {
  FONT_SIZES,
  IconButton,
  MenuItem,
  Tooltip,
  animateDisclosure,
  dropdownMotionConfig,
  layeredColor,
  resolveControlStyle,
  resolveDisclosureContentInset,
  resolveDisclosureTitleStyle,
  resolveElevationShadow,
  resolveFloatingSurfaceStyle,
  resolveHoverRevealClass,
  resolveInteractiveSurfaceTextColors,
  resolveReadingTextStyle,
  resolveSecondaryTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
} from '@maka-agent/ui';
import { appearance } from './appearance';
import { Disclosure } from './Disclosure';
import { HistoryAttachments, type AttachmentFilePreview } from './Attachments';
import type { ToolActivity } from './toolActivity';
import { ToolCard } from './ToolCard';
import { MessageQuotes } from './MessageQuotes';
import {
  MessageCopy,
  readOriginal,
  reportClipboardError,
  writeClipboardText,
  type OriginalMessage,
} from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportButton,
  MessageExportSubmenu,
  resolveHistoryExportMessages,
  type MessageExporter,
} from './MessageExportMenu';
import { historySelectionId, isHistoryRowExportable } from './messageExportSelectionCore';
import { MessageSelectCheckbox, type MessageMultiSelectHandle } from './MessageSelectionBar';
import { MessageQuote } from './MessageQuote';
import { SelectionToolbar } from './SelectionToolbar';
import type { ImagePreview } from './ImageThumbnail';
import type { InlineEdit } from './MessageEdit';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator, ThinkingPeek } from './Loading';
import { useHost } from './host';
import { roomRootLabel } from './roomMessage';
import { createText, errorText } from './text';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const layeredSelected = (fill: string) => {
  const t = useResolvedTheme();
  return t.terminal
    ? t.colors.raised
    : layeredColor(fill, t.colors.text, 'selected', t.dark, t.highContrast);
};
const raisedShadowStyle = () => {
  const t = useResolvedTheme();
  const shadow = resolveElevationShadow(
    1,
    t.isCustomLook ? t.look : null,
    t.colors,
    t.dark,
    t.terminal,
  );
  return shadow ? { boxShadow: shadow } : {};
};

/** What names a message the Host generated in place of its text; null for the user's own. */
export function originLabel(origin: MessageOrigin | null | undefined): string | null {
  // One line: an objective written on several lines reads on as far as there is room.
  return origin?.kind === 'goal'
    ? tr('Pursuing Goal: {objective}', {
        objective: origin.objective.replace(/\s+/g, ' ').trim(),
      })
    : null;
}

/** True when a user body row renders its own body content rather than a note/activity divider. */
export function isStandardBodyUserRow(row: Pick<Row, 'role' | 'field' | 'origin'>): boolean {
  return (
    row.role === 'user' &&
    row.field === 'body' &&
    originLabel(row.origin) === null &&
    !activityMessage(row.origin)
  );
}

function sessionTitle(sessionId: string, senders?: MessageSenders): string {
  const title = senders?.session(sessionId)?.title.trim();
  return title && title !== sessionId ? title : tr('Agent conversation');
}

function senderLabel(sessionId: string, senders?: MessageSenders): string {
  const title = senders?.session(sessionId)?.title.trim();
  return title && title !== sessionId ? tr('From {title}', { title }) : tr('Agent conversation');
}

function SenderLink(props: { sessionId(): string; senders?: MessageSenders }) {
  const source = () => props.senders?.session(props.sessionId());
  const label = () => senderLabel(props.sessionId(), props.senders);
  const canOpen = () => !!source() && !!props.senders?.openBeside;
  const open = (sessionId: string) => {
    if (canOpen() && sessionId === props.sessionId()) props.senders?.openBeside?.(sessionId);
  };
  return (
    <IconButton
      label={tr('Open source conversation beside this one')}
      tooltip={label()}
      icon="split"
      disabled={!canOpen()}
      onPress={inputAction(open, props.sessionId())}
    />
  );
}

function FullAgentMessage(props: {
  original: OriginalMessage;
  sourceId: string;
  /** How the text reads once it is here; plain text when absent. */
  render?(text: () => string): JSX.Element;
}) {
  const host = useHost();
  const body = signal<string | null>(null);
  const failure = createText();
  let alive = true;
  let loadGeneration = 0;
  cleanup(() => {
    alive = false;
    loadGeneration += 1;
  });
  const targetKey = computed(
    () =>
      `${props.original.sessionId}\0${props.original.key}\0${props.original.through}\0${props.sourceId}`,
  );
  effect(() => {
    void targetKey();
    const original = untracked(() => props.original);
    const generation = ++loadGeneration;
    untracked(() => {
      body.set(null);
      failure.set('');
    });
    void readOriginal(host, original, () => alive && generation === loadGeneration).then(
      (text) => {
        if (alive && generation === loadGeneration) body.set(text);
      },
      (reason) => {
        if (alive && generation === loadGeneration)
          failure.set(errorText(reason, 'Message is unavailable'));
      },
    );
  });
  const showLoading = delayed(() => body() === null && !failure(), LOADING_DELAY_MS);
  return (
    <If
      when={body() !== null || !!failure()}
      else={
        <If when={showLoading()}>
          <LoadingIndicator
            label={tr('Reading details…')}
            color={useResolvedTheme().colors.muted}
          />
        </If>
      }
    >
      <If
        when={!failure() && props.render}
        else={
          <Text
            style={{
              ...resolveSecondaryTextStyle(useResolvedTheme()),
              color: failure()
                ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').danger
                : useResolvedTheme().surfaces.panel.foregrounds.text,
              userSelect: 'text',
            }}
            textSource={failure() ? undefined : { id: props.sourceId, offset: 0 }}
          >
            {failure() || body()}
          </Text>
        }
      >
        {props.render!(() => body() ?? '')}
      </If>
    </If>
  );
}

export type MessageViewState = {
  expanded: Signal<boolean>;
  sourceMode: Signal<boolean>;
  /** An edit open in place of a user message. */
  edit?: Signal<InlineEdit | null>;
};
type MessageRowToggle = {
  sessionId: string;
  key: string;
  value: boolean;
};

export function MessageRow(props: {
  item: () => Row;
  /** Desktop main-view Baka chat layout: soft right-aligned user bubble without border/shadow. */
  bakaChat?(): boolean;
  /** Available row content width (px) before MessageRow's own onLayout fires. */
  paneWidth?(): number;
  fillingPrefix?(): boolean;
  compactChat?: boolean;
  /** Drawn in a card beside the conversation, on the sidebar's tone. */
  beside?: boolean;
  localQuickReply?: boolean;
  citations?(): readonly InlineCitation[] | undefined;
  bindToc?: BindTextViewToc;
  bindSearch?: BindSearchHighlight;
  highlightPreview?: PreviewSearchHighlighter;
  hasSources?(): boolean;
  sourcesOpen?(): boolean;
  openSources?(): void;
  highlighted?: () => boolean;
  importantReplies?: ImportantReplies;
  /** How many identical failures this row stands for. */
  repeats?: () => number;
  retrySpec?: SpecRetryControl;
  sessionId: string;
  through: () => number;
  viewState?: MessageViewState;
  previewImage(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  previewTerminal?(ref: string, restoreFocus: () => boolean): void;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  openSession?(sessionId: string): void;
  senders?: MessageSenders;
  userScroll(): void;
  ownerKey?: () => string;
  toolMaxHeight: () => number;
  toolProgress?(id: string): ToolActivity['phase'] | null;
  /** The person is about to open or close this row in place. */
  onOpen?(open: boolean): void;
  onToolReading?(key: string): void;
  inspectTool?(key: string): void;
  finalActions?(
    row: () => Row,
    ownerKey: () => string,
    menu?: MessageMenu,
    selection?: MessageSelection,
    exporter?: MessageExporter,
    trailingIcons?: JSX.Element,
    onActionMenuOpenChange?: (open: boolean) => void,
  ): JSX.Element;
  /** What stays under a reply whether or not its actions show. */
  replyNotes?(row: () => Row, marked: () => ReadonlySet<string>): JSX.Element;
  /** The side questions asked beside a reply, to underline what they quote. */
  sideMarks?(row: Row): readonly SideMark[];
  /** Reports which side mark ids matched inline in this row, for turn-wide note deduplication. */
  onSideMarksMatch?(ids: ReadonlySet<string>, owner?: { rowKey: string; turnId?: string }): void;
  openSide?(sessionId: string): void;
  /** Quotes a user message or its selected passage into the current draft. */
  quoteMessage?(quote: QuoteRef): boolean;
  /** Quotes a selected passage and focuses its inline comment editor. */
  commentMessage?(quote: QuoteRef): boolean;
  /** Jumps the transcript to the target message referenced by a reply quote. */
  onJumpToQuote?(quote: QuoteRef | HistoryQuote): void;
  /** Starts a side question from a selected passage of an assistant reply. */
  askSelection?(row: Row, passage: string, anchorTop?: number): boolean | void;
  /** Whether a side question can currently be started from this assistant reply. */
  canAskSelection?(row: Row): boolean;
  /** Monotonic counter bumped when the transcript scrolls, dismissing stale floating overlays. */
  scrollTick?(): number;
  /** An action on a user message, beside its copy button. */
  editMessage?(row: () => Row, ownerKey: () => string, menu?: MessageMenu): JSX.Element;
  /** What takes a user message's place while `viewState.edit` holds an edit of it. */
  messageEditor?(row: () => Row, ownerKey: () => string): JSX.Element;
  /** An action beside a failure notice. */
  failureActions?(row: () => Row): JSX.Element;
  conversationTitle?: () => string | undefined;
  multiSelect?: MessageMultiSelectHandle;
  multiSelectId?: () => string;
  /** True only when a message genuinely arrives live after session hydration. */
  isLive?: () => boolean;
  galleryOwner?: string | (() => string | undefined);
  testID?: string;
}) {
  const host = useHost();
  const row = props.item;
  const rowKey = (current: Row) => props.ownerKey?.() ?? messageKey(current);
  const currentRowKey = computed(() => rowKey(row()));
  const bakaChat = props.bakaChat;
  const paneWidth = props.paneWidth;
  const localQuickReply = props.localQuickReply;
  const compactChat = props.compactChat;
  const beside = props.beside;
  const citations = props.citations;
  const hasSources = props.hasSources;
  const highlighted = props.highlighted;
  const repeats = props.repeats;
  const through = props.through;
  const previewImage = props.previewImage;
  const openAttachment = props.openAttachment;
  const previewTerminal = props.previewTerminal;
  const openLink = props.openLink;
  const senders = props.senders;
  const userScroll = props.userScroll;
  const toolMaxHeight = props.toolMaxHeight;
  const toolProgress = props.toolProgress;
  const inspectTool = props.inspectTool;
  const finalActions = props.finalActions;
  const replyNotes = props.replyNotes;
  const sideMarks = props.sideMarks;
  const quoteMessage = props.quoteMessage;
  const commentMessage = props.commentMessage;
  const onJumpToQuote = props.onJumpToQuote;
  const askSelection = props.askSelection;
  const canAskSelection = props.canAskSelection;
  const scrollTick = props.scrollTick;
  const editMessage = props.editMessage;
  const messageEditor = props.messageEditor;
  const failureActions = props.failureActions;
  const conversationTitle = props.conversationTitle;
  const multiSelect = props.multiSelect;
  const multiSelectId = props.multiSelectId;
  const fillingPrefix = props.fillingPrefix;

  // Host-generated execution prompts retain their full model input;
  // the conversation names the user-approved work.
  const note = () => (row().role === 'user' ? originLabel(row().origin) : null);
  type MessageRowKind = 'compaction' | 'note' | 'failure' | 'activity' | 'standard';
  const rowKind = computed<MessageRowKind>(() => {
    const current = row();
    if (current.role === 'compaction') return 'compaction';
    if (current.role === 'user' && originLabel(current.origin) !== null) return 'note';
    if (current.role === 'failure') return 'failure';
    if (current.role === 'user' && activityMessage(current.origin)) return 'activity';
    return 'standard';
  });

  const plainSearch = computed(() => {
    const bound = props.bindSearch?.('plain');
    if (bound) cleanup(() => bound.dispose());
    return bound;
  });
  const plainHighlight = () => plainSearch()?.highlight() ?? null;
  const failureText = () => row().text.replace(/^[a-z]/, (letter) => letter.toUpperCase());
  const failureRuns = () => {
    const active = plainHighlight();
    if (!active || active.ranges.length === 0) return null;
    return splitHighlightRuns(failureText(), active.ranges, active.current);
  };
  const fallbackExpanded = signal(false);
  const fallbackSourceMode = signal(false);
  const expanded = () => (props.viewState?.expanded ?? fallbackExpanded)();
  const sourceMode = () => (props.viewState?.sourceMode ?? fallbackSourceMode)();
  const ownsRow = (action: MessageRowToggle) => {
    return action.sessionId === props.sessionId && action.key === rowKey(row());
  };
  const setSourceMode = (action: MessageRowToggle) => {
    if (ownsRow(action)) (props.viewState?.sourceMode ?? fallbackSourceMode).set(action.value);
  };
  const setExpanded = (action: MessageRowToggle) => {
    if (!ownsRow(action)) return;
    // A tool's details keep their own reading place.
    if (row().tool == null && row().role !== 'tool_call') props.onOpen?.(action.value);
    animateDisclosure();
    (props.viewState?.expanded ?? fallbackExpanded).set(action.value);
  };
  const replyActions = () => isReplyWithActions(row()) && Boolean(row().position);
  const iconActions = () =>
    platform.idiom === 'terminal' || replyActions() || sourceMode() || Boolean(hasSources?.());
  const quickDetails = () => !row().position && Boolean(row().replyInfo);
  const actionRow = () => iconActions() || quickDetails();
  const sourceId = () => `${props.sessionId}/${rowKey(row())}`;
  const isBakaMainChat = () => Boolean(bakaChat?.()) && platform.idiom !== 'terminal';
  const userRowWidth = signal(0);
  const userBodyOverflow = signal(false);
  let lastRowKey = untracked(currentRowKey);
  effect(() => {
    const key = currentRowKey();
    if (key === lastRowKey) return;
    lastRowKey = key;
    untracked(() => {
      fallbackExpanded.set(false);
      fallbackSourceMode.set(false);
      userBodyOverflow.set(false);
    });
  });
  // Measure only the full-width outer row container (78% max bubble width), never the
  // shrink-wrapped inner bubble, to avoid false folding or expand/collapse oscillation.
  const effectiveUserRowWidth = () => {
    const measured = userRowWidth();
    if (measured > 0) return measured;
    const pane = paneWidth?.();
    return pane !== undefined && pane > 0 ? pane : 0;
  };
  const maxUserBubbleWidth = () => {
    const width = effectiveUserRowWidth();
    return width > 0 ? Math.floor(width * 0.78) : 0;
  };
  const userPresentation = computed(() => userMessagePresentation(row()));
  const userMarkdownVirtualized = computed(
    () =>
      row().role === 'user' &&
      userPresentation().kind === 'markdown' &&
      !isInvitationOnly(row().text) &&
      expanded() &&
      (isBakaMainChat() ? userBodyOverflow() : userMessagePreviewText(row().text) !== null),
  );
  const sender = () => {
    const value = row();
    if (value.role !== 'user' || (value.origin?.kind === 'room' && value.origin.rootId))
      return null;
    return senderSession(value.origin);
  };
  const scheduled = () => {
    const value = row();
    const origin = value.origin;
    return value.role === 'user' && (origin?.kind === 'automation' || origin?.kind === 'discovery')
      ? origin
      : null;
  };
  const ActivityMessageRow = () => {
    const rootName = (rootId: string) => senders?.rootName?.(rootId) ?? roomRootLabel([], rootId);
    const remoteLabel = (rootId: string, id: string) => id + ' · ' + rootName(rootId);
    const shortRemoteSession = (id: string) => (id.length > 16 ? `…${id.slice(-8)}` : id);
    const title = () => {
      const task = scheduled();
      if (task)
        return tr(task.kind === 'discovery' ? 'Discovery: {title}' : 'Automation: {title}', {
          title: task.title,
        });
      const rawOrigin = row().origin;
      if (rawOrigin?.kind === 'work_facts_delta') return tr('Task update');
      if (rawOrigin?.kind === 'room_space') return `${tr('Room spaces')} · ${rawOrigin.spaceId}`;
      if (rawOrigin?.kind === 'cross_root') {
        const root = rootName(rawOrigin.rootId);
        const label = rawOrigin.sessionId
          ? `${root} · ${shortRemoteSession(rawOrigin.sessionId)}`
          : root;
        return tr('From {title}', { title: label });
      }
      if (rawOrigin?.kind === 'room') {
        const roomName = rawOrigin.rootId
          ? remoteLabel(rawOrigin.rootId, rawOrigin.sessionId)
          : sessionTitle(rawOrigin.sessionId, senders);
        if (rawOrigin.author.kind === 'human' || rawOrigin.author.kind === 'remote_human') {
          return tr('From room human', { room: roomName });
        }
        const sender =
          rawOrigin.author.kind === 'guest_human'
            ? rawOrigin.author.displayName
            : rawOrigin.author.kind === 'guest_agent'
              ? formatGuestAgentName(
                  rawOrigin.author.displayName,
                  rawOrigin.author.ownerName,
                  tr('Guest agent'),
                )
              : rawOrigin.author.kind === 'remote'
                ? remoteLabel(rawOrigin.author.rootId, rawOrigin.author.sessionId)
                : rawOrigin.author.kind === 'scheduled'
                  ? tr('Scheduled')
                  : sessionTitle(rawOrigin.author.execution.sessionId, senders);
        return tr('From room agent', {
          room: roomName,
          sender,
        });
      }
      return senderLabel(sender()!, senders);
    };
    const tooltip = () => {
      const rawOrigin = row().origin;
      if (rawOrigin?.kind === 'cross_root' && rawOrigin.sessionId) {
        return tr('From {title}', {
          title: `${rootName(rawOrigin.rootId)} · ${rawOrigin.sessionId}`,
        });
      }
      return title();
    };
    const preview = computed(() => {
      const value = row();
      if (expanded() || hidesActivityPreview(value.origin)) return '';
      if (value.fragments && value.fragments[0]?.offset !== 0) return '';
      const match = /\S[\s\S]{0,239}/u.exec(value.text);
      const start = match?.[0];
      if (!start) return '';
      const truncated = match.index + start.length < value.text.length;
      const streaming = truncated || value.closedAt === null || Boolean(value.preview);
      return TextView.plainText(TextView.parse(start, { streaming })).replace(/\s+/g, ' ').trim();
    });
    const original = computed<OriginalMessage | null>(() => {
      if (!expanded()) return null;
      const value = row();
      if (
        value.field !== 'body' ||
        !value.position ||
        value.totalBytes === undefined ||
        (hasTextPrefix(value) && messageBytes(value.text) === value.totalBytes)
      )
        return null;
      return {
        sessionId: props.sessionId,
        key: rowKey(value),
        role: 'user',
        position: value.position,
        through: value.metadataThrough ?? through(),
      };
    });
    const agentMarkdown = (text?: () => string) => (
      <MarkdownBody
        sessionId={props.sessionId}
        row={row}
        sourceId={sourceId()}
        galleryOwner={props.galleryOwner}
        bindSearch={props.bindSearch}
        compact
        fullColor
        text={text}
        openLink={openLink}
        userScroll={userScroll}
      />
    );
    return (
      <View style={{ width: '100%', minWidth: 0 }}>
        <Disclosure
          label={preview() ? `${title()} · ${preview()}` : title()}
          tooltip={tooltip()}
          icon={scheduled() || row().origin?.kind === 'work_facts_delta' ? 'activity' : 'split'}
          open={expanded()}
          terminalInset={resolveControlStyle(useResolvedTheme()).paddingHorizontal}
          onPress={inputAction(setExpanded, {
            sessionId: props.sessionId,
            key: rowKey(row()),
            value: !expanded(),
          })}
          trailing={
            <If when={expanded()}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
                <If when={sender()}>
                  <SenderLink sessionId={() => sender()!} senders={senders} />
                </If>
                <MessageCopy
                  row={row}
                  ownerKey={() => rowKey(row())}
                  sessionId={props.sessionId}
                  through={through}
                />
              </View>
            </If>
          }
        >
          <View
            style={{
              flex: 1,
              minWidth: 0,
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
            }}
          >
            <Text
              style={[
                {
                  ...resolveSecondaryTextStyle(useResolvedTheme()),
                  minWidth: 0,
                  maxWidth: preview() ? '48%' : undefined,
                  flexShrink: preview() ? 0 : 1,
                  color: expanded()
                    ? resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').text
                    : resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').secondary,
                },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {title()}
            </Text>
            <If when={preview()}>
              <Text
                style={[
                  {
                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                    minWidth: 0,
                    flexShrink: 1,
                    color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted,
                  },
                  { numberOfLines: 1, textOverflow: 'ellipsis' },
                ]}
              >
                {`·  ${preview()}`}
              </Text>
            </If>
            <If when={!useResolvedTheme().terminal}>
              <Icon
                name={expanded() ? 'down' : 'right'}
                size={12}
                color={resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted}
              />
            </If>
          </View>
        </Disclosure>
        <If when={expanded()}>
          <View
            style={{
              paddingLeft: resolveDisclosureContentInset(useResolvedTheme(), 24),
              paddingVertical: 4,
              gap: 8,
            }}
          >
            <If
              when={original()}
              else={
                <If
                  when={sender() || row().origin?.kind === 'cross_root'}
                  else={
                    <Text
                      style={{
                        ...resolveSecondaryTextStyle(useResolvedTheme()),
                        color: useResolvedTheme().colors.text,
                        userSelect: 'text',
                      }}
                    >
                      <SourceText row={row} sourceId={sourceId()} highlight={plainHighlight} />
                    </Text>
                  }
                >
                  {agentMarkdown()}
                </If>
              }
            >
              <FullAgentMessage
                original={original()!}
                sourceId={sourceId()}
                render={sender() || row().origin?.kind === 'cross_root' ? agentMarkdown : undefined}
              />
            </If>
            <If when={(row().attachments?.length ?? 0) > 0}>
              <HistoryAttachments
                userScroll={userScroll}
                sessionId={props.sessionId}
                through={row().metadataThrough ?? through()}
                position={row().position}
                galleryOwner={props.galleryOwner}
                attachments={row().attachments!}
                preview={previewImage}
                openAttachment={openAttachment}
              />
            </If>
          </View>
        </If>
      </View>
    );
  };
  const StandardMessageRow = () => {
    const text = computed(() => row().text);
    const thinking = () => row().field === 'thinking' || row().role === 'thinking';
    const firstLine = computed(() => (thinking() ? /\S[^\r\n]*/.exec(text()) : null));
    const preview = computed(() => {
      const line = firstLine();
      if (!line) return '';
      const value = row();
      const streaming =
        (value.closedAt === null || Boolean(value.preview)) &&
        line.index + line[0].length >= text().length;
      return TextView.plainText(TextView.parse(line[0], { streaming })).replace(/\s+/g, ' ').trim();
    });
    // A thought still being written passes through a short window under its
    // first line, unless the whole of it is open.
    const streamingThought = () => {
      const line = firstLine();
      if (
        platform.idiom === 'terminal' ||
        !line ||
        !row().preview ||
        row().closedAt != null ||
        expanded()
      )
        return null;
      return (
        text()
          .slice(line.index + line[0].length)
          .trim() || null
      );
    };
    // Thinking that is only a bold title has nothing more to show; any other
    // single line may be longer than its one-line preview.
    const detailed = () => {
      const line = firstLine();
      if (!line) return false;
      if (/\S/.test(text().slice(line.index + line[0].length))) return true;
      return !/^\*\*[^*]+\*\*$/.test(line[0].trim());
    };
    const isTool = () =>
      row().tool != null || row().role === 'tool_call' || row().role === 'tool_result';
    const compact = () => thinking() || isTool();
    const user = () => row().role === 'user';
    const summary = () => `${tr('Thinking')}${preview() ? ` · ${preview()}` : ''}`;
    const timestamp = computed(() => {
      const value = row().timestamp;
      return isValidMessageTimestamp(value) ? messageTime(value) : '';
    });
    const timestampTooltip = () => {
      const value = row().timestamp;
      return isValidMessageTimestamp(value) ? messageDateTime(value) : undefined;
    };
    const showReplyTimestamp = () =>
      !(compactChat && replyActions() && finalActions) &&
      (replyActions() || quickDetails()) &&
      isValidMessageTimestamp(row().timestamp);
    const replyFooterText = computed(() =>
      [showReplyTimestamp() ? timestamp() : '', quickDetails() ? replyDetails(row()) : '']
        .filter(Boolean)
        .join(' · '),
    );
    // On the desktop a message's actions show while the pointer is on it or
    // the keyboard focus is in them; its context menu has the same commands.
    const baseMenu = platform.idiom === 'terminal' ? undefined : createMessageMenu();
    const menu = baseMenu;
    const selection = createMessageSelection();
    if (scrollTick) {
      let lastTick = untracked(scrollTick);
      effect(() => {
        const nextTick = scrollTick();
        if (nextTick !== lastTick) {
          lastTick = nextTick;
          selection.dismissFloating();
        }
      });
    }
    const actionMenuOpen = signal(false);
    const importantTarget = computed(() => {
      const replies = props.importantReplies;
      if (!replies || !replyActions()) return null;
      return historyTurnKey(row()) ? { replies, position: row().position! } : null;
    });
    const important = computed(() => {
      const target = importantTarget();
      return target !== null && target.replies.has(target.position);
    });
    const setImportant = (action: MessageRowToggle) => {
      const target = importantTarget();
      if (target && ownsRow(action) && important() !== action.value)
        void target.replies.set(target.position, action.value);
    };
    const toggleSource = () =>
      inputAction(setSourceMode, {
        sessionId: props.sessionId,
        key: rowKey(row()),
        value: !sourceMode(),
      });
    const Item = (props: { label: string; disabled?: boolean; select(): void }) => (
      <MenuItem
        label={props.label}
        disabled={props.disabled}
        onSelect={props.select}
        style={{ minWidth: 160 }}
      />
    );
    // The passage selected as the menu opened; the selection may go as it opens.
    const copySelection = () => {
      const passage = selection.current();
      return passage ? () => void writeClipboardText(passage).catch(reportClipboardError) : null;
    };
    const askQuickQa = () => {
      if (localQuickReply || !isQuickQaSelectionAvailable()) return null;
      const passage = selection.current();
      if (!passage || !/\S/.test(passage)) return null;
      return () => {
        if (quickQaSelection.open(passage)) selection.clear();
      };
    };
    const canExport = () =>
      isMessageExportSupported() &&
      isHistoryRowExportable(row(), {
        allowAssistant: Boolean(localQuickReply || replyActions()),
      });
    const showExportButton = () => canExport() && !multiSelect?.active();
    const selectionId = () => multiSelectId?.() ?? historySelectionId(rowKey(row()));
    const isSelecting = () => Boolean(multiSelect?.active() && canExport());
    const isSelected = () => Boolean(isSelecting() && multiSelect?.isSelected(selectionId()));
    const exporter = createMessageExporter(
      (current) =>
        resolveHistoryExportMessages(host, row(), {
          sessionId: props.sessionId,
          ownerKey: rowKey(row()),
          through: through(),
          conversationTitle: conversationTitle?.(),
          current,
        }),
      conversationTitle,
      multiSelect
        ? {
            selectMultiple: {
              active: () => multiSelect.active(),
              available: () => isMessageExportSupported() && !multiSelect.active(),
              enter: () => multiSelect.enter(selectionId()),
            },
          }
        : undefined,
    );
    const actionGap = platform.idiom === 'terminal' ? 8 : isTouchIdiom() ? 4 : 2;
    const revealed = () =>
      menu && !compact()
        ? resolveHoverRevealClass(useResolvedTheme(), {
            keepVisible: exporter.menuOpen() || actionMenuOpen(),
            touch: isTouchIdiom(),
          })
        : undefined;
    const marks = () => (sideMarks && !user() ? sideMarks(row()) : []);
    // The side questions whose passage TextView underlined in the reply.
    const marked = signal<ReadonlySet<string>>(new Set());
    let lastStandardRowKey = untracked(currentRowKey);
    effect(() => {
      const key = currentRowKey();
      const turnId = untracked(() => row().turnId);
      const reportMarks = props.onSideMarksMatch;
      if (key !== lastStandardRowKey) {
        lastStandardRowKey = key;
        untracked(() => {
          actionMenuOpen.set(false);
          marked.set(new Set());
          selection.clear();
        });
      }
      if (!reportMarks) return;
      cleanup(() => reportMarks(new Set(), { rowKey: key, turnId }));
    });
    const withMenu = (trigger: JSX.Element) => (
      <ContextMenu
        disabled={compact()}
        offset={4}
        margin={8}
        {...dropdownMotionConfig(useResolvedTheme())}
        popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
        onOpenChange={({ open }) => selection.holdForMenu(open)}
        trigger={trigger}
      >
        <If when={copySelection() !== null}>
          <Item label={tr('Copy selection')} select={() => copySelection()?.()} />
        </If>
        <If when={askQuickQa() !== null}>
          <Item label={tr('Quick Q&A')} select={() => askQuickQa()?.()} />
        </If>
        <Each
          of={menu!.commands().filter((command) => command.action() !== null)}
          key={(command) => command.kind}
        >
          {(command) => (
            <Item
              label={command().label()}
              disabled={command().busy()}
              select={command().action()!}
            />
          )}
        </Each>
        <If when={canExport()}>
          <MessageExportSubmenu exporter={exporter} />
        </If>
        <If when={compactChat && hasSources?.() && replyActions()}>
          <Item label={tr('Sources')} select={() => props.openSources?.()} />
        </If>
        <If when={!user()}>
          <Item
            label={sourceMode() ? tr('Show formatted message') : tr('Show message source')}
            select={toggleSource()}
          />
        </If>
      </ContextMenu>
    );
    const enterStyle = computed(() => {
      currentRowKey();
      return useLiveMessageStyle(Boolean(props.isLive?.()));
    });
    const userTopSpacer = () => user() && !compactChat;
    const userTopPadding = () => (!userTopSpacer() ? 0 : isBakaMainChat() ? 6 : 16);
    const bakaBubbleFill = () => useResolvedTheme().colors.raised;
    const message = (
      <View
        testID={props.testID}
        class={menu && !compact() ? 'group' : undefined}
        onLayout={
          user() && isBakaMainChat()
            ? ({ bounds }) => {
                const width = bounds.size.width;
                if (width > 0 && Math.abs(width - userRowWidth()) >= 2) {
                  userRowWidth.set(width);
                }
              }
            : undefined
        }
        // Launcher questions share a line with their hover actions and leave
        // 12 pt before the reply. The full transcript has actions underneath.
        style={[
          {
            paddingTop: !multiSelect ? userTopPadding() : 0,
            paddingBottom: user() ? (compactChat ? 12 : platform.idiom === 'terminal' ? 16 : 0) : 0,
            gap: 0,
            width: '100%',
          },
          enterStyle(),
        ]}
      >
        <If
          when={user()}
          else={
            <If
              when={compact()}
              else={
                <View
                  class={
                    highlighted && !reduceMotion()
                      ? `transition-colors duration-${useResolvedTheme().motion.release} ease-[cubic-bezier(${useResolvedTheme().motion.easeCurve.join(',')})]`
                      : undefined
                  }
                  style={{
                    gap: compactChat ? 0 : 8,
                    borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 12),
                    backgroundColor: highlighted?.()
                      ? layeredSelected(useResolvedTheme().surfaces.sheet.background)
                      : undefined,
                  }}
                >
                  <If
                    when={sourceMode()}
                    else={
                      <If
                        when={row().role === 'assistant' && row().field === 'body'}
                        else={(() => {
                          const plain = (
                            <View
                              ref={(node) => selection.bindArea('plain', node)}
                              selectable
                              onSelectionChange={(event) =>
                                selection.set(event.text, 'plain', {
                                  pageBounds: event.pageBounds,
                                  dragging: event.dragging,
                                })
                              }
                            >
                              <Text
                                style={{
                                  color: useResolvedTheme().colors.text,
                                  ...resolveReadingTextStyle(useResolvedTheme(), {
                                    chatLineSpacing: appearance.chatLineSpacing(),
                                    includeLetterSpacing: false,
                                  }),
                                }}
                              >
                                <SourceText
                                  row={row}
                                  sourceId={sourceId()}
                                  highlight={plainHighlight}
                                />
                              </Text>
                            </View>
                          );
                          return menu ? withMenu(plain) : plain;
                        })()}
                      >
                        <MarkdownBody
                          retrySpec={props.retrySpec}
                          citations={citations}
                          bindToc={props.bindToc}
                          bindSearch={props.bindSearch}
                          sessionId={props.sessionId}
                          row={row}
                          sourceId={sourceId()}
                          galleryOwner={props.galleryOwner}
                          fillingPrefix={fillingPrefix}
                          openLink={openLink}
                          userScroll={userScroll}
                          menu={menu ? withMenu : undefined}
                          selection={selection}
                          marks={marks}
                          openSide={props.openSide}
                          onMarksMatch={(ids) => {
                            marked.set(ids);
                            props.onSideMarksMatch?.(ids, {
                              rowKey: untracked(currentRowKey),
                              turnId: untracked(() => row().turnId),
                            });
                          }}
                        />
                      </If>
                    }
                  >
                    {(() => {
                      const sourceBody = (
                        <View
                          ref={(node) => selection.bindArea('source', node)}
                          selectable
                          onSelectionChange={(event) =>
                            selection.set(event.text, 'source', {
                              pageBounds: event.pageBounds,
                              dragging: event.dragging,
                            })
                          }
                        >
                          <Text
                            style={{
                              color: useResolvedTheme().colors.text,
                              ...resolveReadingTextStyle(useResolvedTheme(), {
                                chatLineSpacing: appearance.chatLineSpacing(),
                                includeLetterSpacing: false,
                              }),
                            }}
                          >
                            <SourceText
                              row={row}
                              sourceId={sourceId()}
                              highlight={plainHighlight}
                            />
                          </Text>
                        </View>
                      );
                      return menu ? withMenu(sourceBody) : sourceBody;
                    })()}
                  </If>
                  <If when={replyNotes !== undefined && replyActions()}>
                    {replyNotes?.(row, marked)}
                  </If>
                  <If
                    when={localQuickReply && row().role === 'assistant'}
                    else={
                      <If when={actionRow()}>
                        <View
                          style={{
                            flexDirection: 'row',
                            width: '100%',
                            minWidth: 0,
                            justifyContent: 'flex-start',
                            alignItems: 'center',
                            gap: actionGap,
                            // The first glyph starts where the message does.
                            marginLeft:
                              platform.idiom === 'terminal'
                                ? 0
                                : replyActions() || iconActions()
                                  ? isTouchIdiom()
                                    ? -8
                                    : compactCopyInset
                                  : 0,
                          }}
                        >
                          <If when={importantTarget()}>
                            <View class={important() ? undefined : revealed()}>
                              <IconButton
                                size="sm"
                                icon="star"
                                label={
                                  important() ? tr('Unmark as important') : tr('Mark as important')
                                }
                                iconElement={
                                  important() ? (
                                    <Icon
                                      name="star"
                                      filled
                                      size={14}
                                      color={
                                        useResolvedTheme().surfaces.panel.foregrounds.accentText
                                      }
                                    />
                                  ) : undefined
                                }
                                disabled={!props.importantReplies?.ready()}
                                onPress={inputAction(setImportant, {
                                  sessionId: props.sessionId,
                                  key: currentRowKey(),
                                  value: !important(),
                                })}
                              />
                            </View>
                          </If>
                          <View
                            class={revealed()}
                            style={{
                              flexDirection: 'row',
                              flexWrap: 'wrap',
                              minWidth: 0,
                              flex: 1,
                              alignItems: 'center',
                              gap: actionGap,
                            }}
                          >
                            <If when={replyActions()}>
                              <If
                                when={finalActions}
                                else={
                                  <>
                                    <MessageCopy
                                      compact
                                      row={row}
                                      ownerKey={() => rowKey(row())}
                                      sessionId={props.sessionId}
                                      through={through}
                                      menu={menu}
                                    />
                                    <If when={showExportButton()}>
                                      <MessageExportButton compact exporter={exporter} />
                                    </If>
                                  </>
                                }
                              >
                                {finalActions?.(
                                  row,
                                  () => rowKey(row()),
                                  menu,
                                  selection,
                                  exporter,
                                  <>
                                    <If when={hasSources?.() && !compactChat}>
                                      <IconButton
                                        size="sm"
                                        label={tr('Sources')}
                                        icon="globe"
                                        selected={Boolean(props.sourcesOpen?.())}
                                        onPress={() => props.openSources?.()}
                                      />
                                    </If>
                                    <If when={iconActions() && !compactChat}>
                                      <IconButton
                                        size="sm"
                                        label={
                                          sourceMode()
                                            ? tr('Show formatted message')
                                            : tr('Show message source')
                                        }
                                        icon={sourceMode() ? 'file' : 'code'}
                                        selected={sourceMode()}
                                        onPress={toggleSource()}
                                      />
                                    </If>
                                  </>,
                                  (open) => actionMenuOpen.set(open),
                                )}
                              </If>
                            </If>
                            <If when={!(replyActions() && finalActions !== undefined)}>
                              <If when={hasSources?.() && !(compactChat && replyActions())}>
                                <IconButton
                                  size="sm"
                                  label={tr('Sources')}
                                  icon="globe"
                                  selected={Boolean(props.sourcesOpen?.())}
                                  onPress={() => props.openSources?.()}
                                />
                              </If>
                              <If when={iconActions() && !(compactChat && replyActions())}>
                                <IconButton
                                  size="sm"
                                  label={
                                    sourceMode()
                                      ? tr('Show formatted message')
                                      : tr('Show message source')
                                  }
                                  icon={sourceMode() ? 'file' : 'code'}
                                  selected={sourceMode()}
                                  onPress={toggleSource()}
                                />
                              </If>
                            </If>
                            <If when={replyFooterText()}>
                              <Text
                                tooltip={
                                  <Tooltip
                                    content={showReplyTimestamp() ? timestampTooltip() : undefined}
                                  />
                                }
                                style={{
                                  color: useResolvedTheme().colors.muted,
                                  fontSize: FONT_SIZES.caption,
                                  lineHeight: 16,
                                  paddingLeft: 2,
                                  flexShrink: 1,
                                }}
                              >
                                {replyFooterText()}
                              </Text>
                            </If>
                          </View>
                        </View>
                      </If>
                    }
                  >
                    <View class={revealed()} style={{ marginLeft: compactCopyInset }}>
                      <CompactReplyFooter
                        copy={<LocalMessageCopy text={() => row().text} />}
                        extra={
                          <If when={showExportButton()}>
                            <MessageExportButton compact exporter={exporter} />
                          </If>
                        }
                        at={row().timestamp}
                        metrics={() => replyMetrics(row())}
                      />
                    </View>
                  </If>
                </View>
              }
            >
              <If
                when={isTool()}
                else={
                  <View>
                    <Disclosure
                      label={summary()}
                      tooltip={summary()}
                      leading={platform.idiom === 'terminal' ? 'none' : 'blank'}
                      foldable={detailed()}
                      open={expanded() && detailed()}
                      onPress={inputAction(setExpanded, {
                        sessionId: props.sessionId,
                        key: rowKey(row()),
                        value: !expanded(),
                      })}
                      trailing={
                        <If when={expanded() && detailed()}>
                          <IconButton
                            label={
                              sourceMode()
                                ? tr('Show formatted thinking')
                                : tr('Show thinking source')
                            }
                            icon={sourceMode() ? 'file' : 'markdown'}
                            selected={sourceMode()}
                            onPress={inputAction(setSourceMode, {
                              sessionId: props.sessionId,
                              key: rowKey(row()),
                              value: !sourceMode(),
                            })}
                          />
                        </If>
                      }
                    >
                      <If when={useResolvedTheme().terminal}>
                        <Icon
                          name="thinking"
                          color={
                            resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').muted
                          }
                        />
                      </If>
                      {(() => {
                        const titleRuns = computed(() => {
                          const titleText = preview();
                          const active = props.highlightPreview?.(titleText, rowKey(row()));
                          if (!active || active.ranges.length === 0) return null;
                          return splitHighlightRuns(titleText, active.ranges, active.current);
                        });
                        return (
                          <Text
                            style={[
                              {
                                ...resolveDisclosureTitleStyle(useResolvedTheme()),
                                color: resolveInteractiveSurfaceTextColors(
                                  useResolvedTheme(),
                                  'panel',
                                ).secondary,
                              },
                              { numberOfLines: 1, textOverflow: 'ellipsis' },
                            ]}
                          >
                            <If when={titleRuns() !== null} else={preview()}>
                              <Each
                                of={titleRuns() ?? []}
                                key={(run) => `${run.offset}:${run.text.length}`}
                              >
                                {(run) => (
                                  <Text
                                    style={
                                      run().kind === 'plain'
                                        ? undefined
                                        : {
                                            backgroundColor: searchMatchBackground(
                                              useResolvedTheme().dark,
                                              run().kind === 'current',
                                            ),
                                          }
                                    }
                                  >
                                    {run().text}
                                  </Text>
                                )}
                              </Each>
                            </If>
                          </Text>
                        );
                      })()}
                    </Disclosure>
                    <If when={streamingThought() !== null}>
                      <ThinkingPeek
                        text={() => streamingThought() ?? ''}
                        inset={resolveDisclosureContentInset(useResolvedTheme(), 24)}
                      />
                    </If>
                    <If when={expanded() && detailed()}>
                      <View
                        style={{
                          paddingLeft: resolveDisclosureContentInset(useResolvedTheme(), 24),
                          paddingVertical: 4,
                        }}
                      >
                        <If
                          when={sourceMode()}
                          else={
                            <MarkdownBody
                              retrySpec={props.retrySpec}
                              citations={citations}
                              bindSearch={props.bindSearch}
                              sessionId={props.sessionId}
                              row={row}
                              sourceId={sourceId()}
                              openLink={openLink}
                              userScroll={userScroll}
                              compact
                            />
                          }
                        >
                          <Text
                            style={[
                              {
                                ...resolveSecondaryTextStyle(useResolvedTheme()),
                                color: useResolvedTheme().colors.muted,
                              },
                              { userSelect: 'text' },
                            ]}
                          >
                            <SourceText
                              row={row}
                              sourceId={sourceId()}
                              highlight={plainHighlight}
                            />
                          </Text>
                        </If>
                      </View>
                    </If>
                  </View>
                }
              >
                <ToolCard
                  openLink={openLink}
                  row={row}
                  progress={() => toolProgress?.(row().tool?.toolUseId ?? '') ?? null}
                  sessionId={props.sessionId}
                  through={through}
                  ownerKey={() => rowKey(row())}
                  expanded={() => expanded() ?? false}
                  original={() => sourceMode() ?? false}
                  maxHeight={toolMaxHeight}
                  reading={() => {
                    if (expanded()) props.onToolReading?.(rowKey(row()));
                  }}
                  previewImage={previewImage}
                  previewTerminal={previewTerminal}
                  senders={senders}
                  userScroll={userScroll}
                  expand={(action) => {
                    if (!ownsRow(action)) return;
                    setExpanded(action);
                    if (action.value) props.onToolReading?.(action.key);
                  }}
                  showOriginal={setSourceMode}
                  inspect={inspectTool}
                />
              </If>
            </If>
          }
        >
          <If
            when={!!messageEditor && (props.viewState?.edit?.() ?? null) !== null}
            else={
              <View
                style={
                  compactChat
                    ? {
                        width: '100%',
                        flexDirection: 'row-reverse',
                        flexWrap: 'wrap',
                        alignItems: 'center',
                        justifyContent: 'flex-start',
                        gap: 8,
                      }
                    : undefined
                }
              >
                <View
                  style={{
                    alignSelf: compactChat ? 'center' : 'flex-end',
                    maxWidth: '78%',
                    width: userMarkdownVirtualized() ? '78%' : undefined,
                    alignItems: 'flex-end',
                    gap: 6,
                  }}
                >
                  <If when={(row().attachments?.length ?? 0) > 0}>
                    <View
                      style={{
                        maxWidth: '100%',
                        position: 'relative',
                      }}
                    >
                      <If
                        when={
                          Boolean(highlighted) &&
                          row().text.trim().length === 0 &&
                          (row().quotes?.length ?? 0) === 0
                        }
                      >
                        <View
                          accessibilityElementsHidden
                          class={
                            !reduceMotion()
                              ? `transition-colors duration-${useResolvedTheme().motion.release} ease-[cubic-bezier(${useResolvedTheme().motion.easeCurve.join(',')})]`
                              : undefined
                          }
                          style={{
                            position: 'absolute',
                            top: -4,
                            right: -4,
                            bottom: -4,
                            left: -4,
                            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 12),
                            backgroundColor: highlighted?.()
                              ? layeredSelected(useResolvedTheme().colors.surface)
                              : 'transparent',
                            pointerEvents: 'none',
                          }}
                        />
                      </If>
                      <HistoryAttachments
                        userScroll={userScroll}
                        sessionId={props.sessionId}
                        through={row().metadataThrough ?? through()}
                        position={row().position}
                        galleryOwner={props.galleryOwner}
                        attachments={row().attachments!}
                        preview={previewImage}
                        openAttachment={openAttachment}
                      />
                    </View>
                  </If>
                  <If
                    when={
                      row().text.trim().length > 0 ||
                      (row().quotes?.length ?? 0) > 0 ||
                      (row().attachments?.length ?? 0) === 0
                    }
                  >
                    <View
                      class={
                        highlighted && !reduceMotion()
                          ? `transition-colors duration-${useResolvedTheme().motion.release} ease-[cubic-bezier(${useResolvedTheme().motion.easeCurve.join(',')})]`
                          : undefined
                      }
                      style={{
                        maxWidth: '100%',
                        width:
                          userPresentation().kind === 'markdown' && isInvitationOnly(row().text)
                            ? 352
                            : userMarkdownVirtualized()
                              ? '100%'
                              : undefined,
                        paddingHorizontal: 14,
                        paddingVertical: compactChat ? 7 : 8,
                        gap: 6,
                        ...(useResolvedTheme().terminal
                          ? {
                              borderRadius: resolveThemeNominalRadius(
                                useResolvedTheme(),
                                compactChat ? 12 : 14,
                              ),
                            }
                          : isBakaMainChat()
                            ? {
                                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 13),
                                ...(useResolvedTheme().highContrast
                                  ? {
                                      borderWidth: useResolvedTheme().geometry.lineWidth,
                                      borderColor: useResolvedTheme().colors.line,
                                    }
                                  : { borderWidth: 0 }),
                              }
                            : {
                                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 12),
                                borderWidth: useResolvedTheme().geometry.lineWidth,
                                borderColor: useResolvedTheme().colors.lineSoft,
                                ...raisedShadowStyle(),
                              }),
                        backgroundColor: isBakaMainChat()
                          ? highlighted?.()
                            ? layeredSelected(bakaBubbleFill())
                            : bakaBubbleFill()
                          : highlighted?.()
                            ? layeredSelected(useResolvedTheme().colors.surface)
                            : beside
                              ? useResolvedTheme().surfaces.panel.background
                              : useResolvedTheme().terminal
                                ? useResolvedTheme().surfaces.group.background
                                : useResolvedTheme().colors.surface,
                      }}
                    >
                      <MessageQuotes
                        quotes={() => row().quotes ?? []}
                        onJumpToQuote={onJumpToQuote}
                        history={() => {
                          const { position, metadataThrough } = row();
                          return position
                            ? {
                                sessionId: props.sessionId,
                                position,
                                through: metadataThrough ?? through(),
                              }
                            : null;
                        }}
                      />
                      <UserMessageBody
                        text={() => row().text}
                        expanded={props.viewState?.expanded ?? fallbackExpanded}
                        maxLines={isBakaMainChat() ? bakaUserMessagePreviewLines : undefined}
                        availableWidth={isBakaMainChat() ? maxUserBubbleWidth : undefined}
                        onOverflowChange={
                          isBakaMainChat()
                            ? (overflow) => {
                                if (userBodyOverflow() !== overflow) {
                                  userBodyOverflow.set(overflow);
                                }
                              }
                            : undefined
                        }
                        menu={menu ? withMenu : undefined}
                        onToggle={(open) => {
                          if (!open) selection.clear();
                          props.onOpen?.(open);
                        }}
                        highlightPreview={props.highlightPreview}
                      >
                        <SkillMessage
                          row={row}
                          presentation={userPresentation}
                          sourceId={sourceId()}
                          sessionId={props.sessionId}
                          galleryOwner={props.galleryOwner}
                          virtualized={userMarkdownVirtualized() ? undefined : false}
                          openSession={props.openSession}
                          openLink={openLink}
                          userScroll={userScroll}
                          menu={menu ? withMenu : undefined}
                          selection={selection}
                          bindSearch={props.bindSearch}
                        />
                      </UserMessageBody>
                    </View>
                  </If>
                </View>
                <View
                  class={revealed()}
                  style={
                    compactChat
                      ? {
                          flexDirection: 'row',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                          justifyContent: 'flex-end',
                          gap: isTouchIdiom() ? 4 : 2,
                          flexShrink: 1,
                          minWidth: 0,
                        }
                      : {
                          alignSelf: 'flex-end',
                          width: '78%',
                          minWidth: 0,
                          flexDirection: 'row',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                          justifyContent: 'flex-end',
                          gap: platform.idiom === 'terminal' ? 8 : isTouchIdiom() ? 4 : 2,
                          paddingTop: 3,
                          // The last glyph ends where the bubble does.
                          marginRight: platform.idiom === 'terminal' ? 0 : isTouchIdiom() ? -8 : -4,
                        }
                  }
                >
                  <If when={timestamp()}>
                    <Text
                      tooltip={<Tooltip content={timestampTooltip()} />}
                      style={{
                        color: useResolvedTheme().colors.muted,
                        fontSize: FONT_SIZES.caption,
                        lineHeight: 16,
                        paddingRight: 4,
                      }}
                    >
                      {timestamp()}
                    </Text>
                  </If>
                  <If
                    when={localQuickReply}
                    else={
                      <>
                        <MessageCopy
                          compact
                          row={row}
                          ownerKey={() => rowKey(row())}
                          sessionId={props.sessionId}
                          through={through}
                          menu={menu}
                        />
                        <If when={showExportButton()}>
                          <MessageExportButton compact exporter={exporter} />
                        </If>
                        <If when={quoteMessage !== undefined}>
                          <MessageQuote
                            compact
                            menuOnly={compactChat}
                            row={row}
                            ownerKey={() => rowKey(row())}
                            sessionId={props.sessionId}
                            through={through}
                            menu={menu}
                            selection={selection}
                            quote={quoteMessage!}
                            comment={commentMessage}
                          />
                        </If>
                      </>
                    }
                  >
                    <LocalMessageCopy user text={() => row().text} />
                    <If when={showExportButton()}>
                      <MessageExportButton compact exporter={exporter} />
                    </If>
                  </If>
                  {editMessage?.(row, () => rowKey(row()), menu)}
                </View>
              </View>
            }
          >
            {messageEditor?.(row, () => rowKey(row()))}
          </If>
        </If>
        <If
          when={
            row().field === 'body' &&
            row().position !== undefined &&
            (row().role === 'user' ||
              (row().role === 'assistant' &&
                (row().finalOutput || row().position!.kind !== 'live')))
          }
        >
          <SelectionToolbar
            selection={selection}
            onQuote={
              quoteMessage
                ? (passage) => {
                    const current = row();
                    return quoteMessage({
                      text: passage,
                      ...(current.messageId ? { sourceMessageId: current.messageId } : {}),
                      ...(current.turnId ? { sourceTurnId: current.turnId } : {}),
                    });
                  }
                : undefined
            }
            onComment={
              commentMessage
                ? (passage) => {
                    const current = row();
                    return commentMessage({
                      text: passage,
                      ...(current.messageId ? { sourceMessageId: current.messageId } : {}),
                      ...(current.turnId ? { sourceTurnId: current.turnId } : {}),
                    });
                  }
                : undefined
            }
            onAsk={
              askSelection && row().role === 'assistant' && canAskSelection?.(row()) !== false
                ? (passage, anchorTop) => askSelection(row(), passage, anchorTop)
                : undefined
            }
          />
        </If>
      </View>
    );
    const rowContent = !menu ? message : withMenu(message);
    if (!multiSelect) return rowContent;
    return (
      <View style={{ alignSelf: 'stretch', paddingTop: userTopPadding() }}>
        <View
          style={{
            alignSelf: 'stretch',
            flexDirection: 'row',
            alignItems: 'flex-start',
            gap: isSelecting() ? 8 : 0,
            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), 12),
            backgroundColor: isSelected() ? useResolvedTheme().colors.accent + '12' : undefined,
            paddingHorizontal: isSelecting() ? 6 : 0,
            marginHorizontal: isSelecting() ? -6 : 0,
          }}
        >
          <If when={isSelecting()}>
            <MessageSelectCheckbox
              selected={isSelected}
              disabled={multiSelect.busy()}
              onToggle={() => multiSelect.toggle(selectionId())}
              style={{ marginTop: userTopSpacer() ? 4 : 2 }}
            />
          </If>
          <View style={{ flex: 1, minWidth: 0 }}>{rowContent}</View>
        </View>
      </View>
    );
  };

  return (
    <If
      when={rowKind() === 'compaction'}
      else={
        <If
          when={rowKind() === 'note'}
          else={
            <If
              when={rowKind() === 'failure'}
              else={
                <If when={rowKind() === 'activity'} else={<StandardMessageRow />}>
                  <ActivityMessageRow />
                </If>
              }
            >
              <View style={{ gap: 4, paddingVertical: 4 }}>
                <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 4 }}>
                  <If when={platform.idiom !== 'terminal'}>
                    <View
                      style={{
                        height: resolveSecondaryTextStyle(useResolvedTheme()).lineHeight,
                        justifyContent: 'center',
                        flexShrink: 0,
                      }}
                    >
                      <Icon
                        name="statusError"
                        color={
                          resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel').warning
                        }
                      />
                    </View>
                  </If>
                  <Text
                    style={[
                      {
                        ...resolveSecondaryTextStyle(useResolvedTheme()),
                        color: resolveInteractiveSurfaceTextColors(useResolvedTheme(), 'panel')
                          .warning,
                        flex: 1,
                        minWidth: 0,
                      },
                      { userSelect: 'text' },
                    ]}
                  >
                    {/* Host reasons start in lower case: "model HTTP request failed …". */}
                    <If when={failureRuns() !== null} else={failureText()}>
                      <Each
                        of={failureRuns() ?? []}
                        key={(run) => `${run.offset}:${run.text.length}`}
                      >
                        {(run) => (
                          <Text
                            style={
                              run().kind === 'plain'
                                ? undefined
                                : {
                                    backgroundColor: searchMatchBackground(
                                      useResolvedTheme().dark,
                                      run().kind === 'current',
                                    ),
                                  }
                            }
                          >
                            {run().text}
                          </Text>
                        )}
                      </Each>
                    </If>
                    {(repeats?.() ?? 1) > 1
                      ? ` · ${tr('Failed {count} times', { count: repeats!() })}`
                      : ''}
                  </Text>
                </View>
                {failureActions?.(row)}
              </View>
            </If>
          }
        >
          <NoteDivider label={note() ?? ''} />
        </If>
      }
    >
      <CompactionDivider state="completed" durationMs={() => row().compaction?.durationMs ?? 0} />
    </If>
  );
}
