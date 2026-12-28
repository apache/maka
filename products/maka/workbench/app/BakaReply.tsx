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
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type ViewRef,
} from 'nsh';
import { ContextMenu, MenuItem } from 'nsh/base';
import { CodeBlockAction, codeBlockActions } from './codeBlockLook';
import { ArtifactAttachments, type AttachmentFilePreview } from './Attachments';
import type { ImagePreview } from './ImageThumbnail';
import { MarkdownImageView } from './MarkdownImage';
import { MermaidView } from './MermaidView';
import { SpecView, markdownExtensions } from './SpecView';
import {
  BakaChoiceCard,
  type BakaChoiceDismissHandler,
  type BakaChoiceSubmitHandler,
} from './BakaChoiceCard';
import {
  bakaChoiceItemKey,
  formatBakaMessagePlainText,
  resolveBakaChoiceNavPosition,
  type BakaOpenChoiceLike,
} from './bakaChoicesCore';
import { ThemeCard } from './ThemeCard';
import { bakaPartPrefix, describeBakaReplyMessages } from './bakaTranscriptCore';
import { firstVisibleBakaGroupHeader, resolveBakaHeaderLayout } from './compactTurnHeaderCore';
import type { BakaTranscriptMessage } from './bakaTranscript';
import { MessageTextView } from './LinkContextMenu';
import { chatMarkdownBlockGap, chatMarkdownStyles } from './MarkdownBody';
import { messageDateTime, messageTime } from './localDayClock';
import { tr } from './locale';
import { isValidMessageTimestamp } from './messageTimeCore';
import { compactCopyInset, CompactReplyFooter, LocalMessageCopy } from './CompactReplyFooter';
import type { replyMetrics } from './replyDetails';
import { Icon } from './Icon';
import { useBakaNavigation } from './ui';
import { useHost } from './host';
import { defaultBakaAppearance } from './bakaAppearance';
import { BakaAvatarView } from './BakaSidebarAvatar';
export { BakaWorking } from './BakaWorking';
import { splitSpecMarkdown, type SpecRetryControl } from './spec/session.ts';
import type { BindTextViewToc } from './turnToc';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportButton,
  MessageExportSubmenu,
  resolveBakaExportMessages,
} from './MessageExportMenu';
import { bakaSelectionId, isBakaMessageExportable } from './messageExportSelectionCore';
import { MessageSelectCheckbox, type MessageMultiSelectHandle } from './MessageSelectionBar';
import { createMessageSelection } from './messageSelection';
import { isQuickQaSelectionAvailable } from './quickQaAvailability';
import { quickQaSelection } from './quickQaSelection';
import { SelectionToolbar } from './SelectionToolbar';
import type { SideMark } from './sideQuestions';
import {
  Button,
  C,
  DISCLOSURE_GAP,
  DISCLOSURE_LEADING_SLOT,
  IconButton,
  captionTextStyle,
  chatBodyTextStyle,
  controlStyle,
  disclosureInset,
  dropdownMotionProps,
  fontSizes,
  fontWeights,
  motion,
  floatingStyle,
  hoverRevealClass,
  isTouchIdiom,
  layered,
  menuDetailTextStyle,
  menuRowHoverStyle,
  menuRowStyle,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  secondaryTextStyle,
  singleLineText,
  stateLayer,
  textTooltip,
} from './ui';

export type MergedBakaHeaderProps = {
  showRecord: () => boolean;
  recordLabel: () => string;
  workerTitle: () => string;
  openWorker?: () => void;
  timestamp: () => string;
  timestampTooltip: () => string | undefined;
  paneWidth?: () => number;
  highlighted?: () => boolean;
};

export function isBakaReplyMessageVisible(
  message: BakaTranscriptMessage,
  hasSessionId: boolean,
): boolean {
  return (
    isBakaMessageExportable(message) ||
    Boolean(hasSessionId && (message.attachments?.length ?? 0) > 0) ||
    Boolean(message.discovery) ||
    Boolean(message.choices)
  );
}

function formatBakaRecordLabel(title: string): string {
  return title ? tr('View the record of {title}', { title }) : tr('View the record of the worker');
}

export function createMergedBakaHeaderProps(options: {
  messages: () => readonly BakaTranscriptMessage[];
  hasSessionId: boolean;
  resolveWorker?: (workerSessionId: string) => {
    title: () => string;
    exists: () => boolean;
    open(): void;
  };
  paneWidth?: () => number;
  highlighted?: (firstVisibleSequence: number | null) => boolean;
}): MergedBakaHeaderProps {
  const isVisible = (message: BakaTranscriptMessage) =>
    isBakaReplyMessageVisible(message, options.hasSessionId);
  const firstGroup = computed(() => firstVisibleBakaGroupHeader(options.messages(), isVisible));
  const worker = computed(() => {
    const id = firstGroup()?.workerSessionId;
    return id ? options.resolveWorker?.(id) : undefined;
  });
  const timestamp = computed(() => {
    const value = firstGroup()?.firstVisibleAt;
    return isValidMessageTimestamp(value) ? messageTime(value) : '';
  });
  return {
    showRecord: () => Boolean(worker()?.exists()) && !firstGroup()?.groupHasDiscovery,
    recordLabel: () => formatBakaRecordLabel(worker()?.title().trim() ?? ''),
    workerTitle: () => worker()?.title().trim() ?? '',
    openWorker: () => worker()?.open(),
    timestamp,
    timestampTooltip: () => {
      const value = firstGroup()?.firstVisibleAt;
      return isValidMessageTimestamp(value) ? messageDateTime(value) : undefined;
    },
    paneWidth: options.paneWidth,
    highlighted: options.highlighted
      ? () => options.highlighted!(firstGroup()?.firstVisibleSequence ?? null)
      : undefined,
  };
}

export function BakaReplyHeader(
  props: MergedBakaHeaderProps & {
    inlineSummary?: () => JSX.Element;
    showTrailing?: () => boolean;
    trailing?: (options: { iconOnly: () => boolean }) => JSX.Element;
  },
) {
  const host = useHost();
  const work = useBakaNavigation()?.work;
  const appearance = () => work?.appearance(host.rootId) ?? defaultBakaAppearance;
  const measuredWidth = signal<number | null>(null);
  const effectiveWidth = () => {
    const pane = props.paneWidth?.();
    return (
      measuredWidth() ??
      (pane !== undefined && pane > 0 ? pane : undefined) ??
      Math.max(0, windowSize().width - 32)
    );
  };
  const hasInlineSummary = () => props.inlineSummary !== undefined;
  const hasTrailing = () =>
    props.trailing !== undefined && (props.showTrailing ? props.showTrailing() : true);
  const headerLayout = computed(() =>
    resolveBakaHeaderLayout({
      width: effectiveWidth(),
      showRecord: props.showRecord(),
      hasInlineSummary: hasInlineSummary(),
      hasTrailing: hasTrailing(),
    }),
  );
  const recordButton = () => (
    <Button
      accessibilityLabel={props.recordLabel()}
      tooltip={textTooltip(() => props.workerTitle() || props.recordLabel())}
      onPress={() => props.openWorker?.()}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        gap: 4,
        minHeight: 22,
        paddingHorizontal: 5,
        marginHorizontal: -2,
        borderRadius: radius(6),
        minWidth: 0,
        flexShrink: 1,
        maxWidth: hasInlineSummary() && !headerLayout().stackRecord ? 180 : undefined,
        backgroundColor: 'transparent',
      }}
      hoverStyle={{ backgroundColor: stateLayer('quiet') }}
      activeStyle={{ backgroundColor: stateLayer('press') }}
      focusStyle={quietFocusStyle()}
    >
      <Icon name="split" size={14} color={C.secondary} />
      <Text
        style={[
          {
            fontSize: fontSizes.small,
            lineHeight: 18,
            fontWeight: fontWeights.regular,
            color: C.secondary,
            minWidth: 0,
            flexShrink: 1,
          },
          singleLineText,
        ]}
      >
        {props.workerTitle() || props.recordLabel()}
      </Text>
      <Icon name="right" size={14} color={C.muted} />
    </Button>
  );
  return (
    <View
      onLayout={({ bounds }) => {
        const width = bounds.size.width;
        if (width > 0 && measuredWidth() !== width) measuredWidth.set(width);
      }}
      style={{
        width: '100%',
        gap: 2,
      }}
    >
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          minHeight: 22,
          width: '100%',
        }}
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            flexShrink: 0,
          }}
        >
          <BakaAvatarView
            appearance={appearance()}
            state={work?.visualState(host.rootId) ?? 'idle'}
            size={20}
          />
          <Text
            style={{
              fontSize: fontSizes.secondary,
              lineHeight: 18,
              fontWeight: fontWeights.semibold,
              color: C.text,
            }}
          >
            {appearance().displayName ?? tr('Baka')}
          </Text>
        </View>
        <If when={props.showRecord() && !headerLayout().stackRecord}>{recordButton()}</If>
        <If when={Boolean(props.timestamp())}>
          <Text
            tooltip={textTooltip(props.timestampTooltip)}
            style={{
              fontSize: fontSizes.small,
              lineHeight: 18,
              color: C.muted,
              flexShrink: 0,
            }}
          >
            {props.timestamp()}
          </Text>
        </If>
        <If when={hasInlineSummary() && !headerLayout().stackSummary}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              minWidth: 0,
              flexShrink: 2,
            }}
          >
            {props.inlineSummary!()}
          </View>
        </If>
        <If when={hasTrailing()}>
          <View
            style={{
              marginLeft: 'auto',
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              flexShrink: 0,
              maxWidth: '45%',
            }}
          >
            {props.trailing!({ iconOnly: () => headerLayout().compactTrailing })}
          </View>
        </If>
      </View>
      <If when={headerLayout().stackRecord || headerLayout().stackSummary}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            width: '100%',
            minWidth: 0,
          }}
        >
          <If when={headerLayout().stackRecord}>{recordButton()}</If>
          <If when={headerLayout().stackSummary && hasInlineSummary()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                minWidth: 0,
                flexShrink: 1,
              }}
            >
              {props.inlineSummary!()}
            </View>
          </If>
        </View>
      </If>
    </View>
  );
}

/** Messages the Baka sent with `SendUser`, shown as its reply in the Chat view. */
export function BakaReply(props: {
  messages: () => BakaTranscriptMessage[];
  /** Desktop main-view Baka chat layout: per-group header attribution and top task source. */
  bakaChat?(): boolean;
  /** Suppress the first visible group header when merged into the preceding summary row. */
  hideFirstGroupHeader?(): boolean;
  /** True when the hoisted merged header directly touches this reply (collapsed), so highlights join seamlessly. */
  mergedHeaderCollapsed?(): boolean;
  /** Current reading pane width (px) so narrow headers avoid a first-frame layout jump. */
  paneWidth?(): number;
  retrySpec?: {
    canSend(): boolean;
    busy?(): boolean;
    send(prompt: string, message: BakaTranscriptMessage): boolean | Promise<boolean>;
  };
  bindToc?: BindTextViewToc;
  sessionId?: string;
  imageSession?(target: string): string;
  metrics?(at: number): ReturnType<typeof replyMetrics>;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  userScroll(): void;
  quote?(message: BakaTranscriptMessage, text: string): boolean | void;
  /** Reply to this specific Baka message (sets single-target reply bar in Composer). */
  reply?(message: BakaTranscriptMessage, workerTitle?: string): boolean | void;
  comment?(message: BakaTranscriptMessage, text: string): boolean | void;
  /** Sequence of a specific Baka message currently highlighted via jump-to-reply. */
  highlightedSequence?: () => number | null;
  /** Resolves a user messageId referenced by `message.replyToMessageId` into a display excerpt. */
  resolveReplyTarget?(messageId: string): { label: string; excerpt: string; available: boolean };
  /** Jumps the transcript to the user message referenced by `message.replyToMessageId`. */
  onJumpToUserMessage?(messageId: string): void;
  askBeside?(
    message: BakaTranscriptMessage,
    text: string | null,
    anchorTop?: number,
  ): boolean | void;
  sideMarks?(message: BakaTranscriptMessage): readonly SideMark[];
  openSide?(sessionId: string): void;
  replyNotes?(marked: () => ReadonlySet<string>): JSX.Element;
  scrollTick?(): number;
  openInvestigation?(sessionId: string): void;
  /** Resolves a per-message worker session id into a live clickable worker record handle. */
  resolveWorker?(workerSessionId: string): {
    title: () => string;
    exists: () => boolean;
    open(): void;
  };
  conversationTitle?: () => string | undefined;
  multiSelect?: MessageMultiSelectHandle;
  highlighted?: () => boolean;
  previewImage?(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  onSubmitChoice?: BakaChoiceSubmitHandler;
  onDismissChoice?: BakaChoiceDismissHandler;
  openChoices?: () => readonly BakaOpenChoiceLike[];
  highlightedChoiceKey?: () => string | null;
  onNavigateChoice?: (target: BakaOpenChoiceLike) => void;
  registerChoiceCardRef?: (key: string, node: ViewRef | null, previous?: ViewRef | null) => void;
  registerMessageRef?: (sequence: number, node: ViewRef | null, previous?: ViewRef | null) => void;
}) {
  const marked = signal<ReadonlySet<string>>(new Set());
  const segmentMatches = new Map<string, readonly string[]>();
  const sameIds = (a: readonly string[] | undefined, b: readonly string[]) =>
    (a?.length ?? 0) === b.length && b.every((id, index) => a?.[index] === id);
  const reportMatches = () => {
    const matched = new Set<string>();
    for (const ids of segmentMatches.values()) for (const id of ids) matched.add(id);
    const prev = untracked(marked);
    if (matched.size === prev.size && [...matched].every((id) => prev.has(id))) return;
    marked.set(matched);
  };
  const formatRecordLabel = formatBakaRecordLabel;
  const isVisibleBakaMessage = (message: BakaTranscriptMessage) =>
    isBakaReplyMessageVisible(message, Boolean(props.sessionId));
  const useBakaHeader = () => Boolean(props.bakaChat?.()) && !props.metrics;
  const messageLayouts = computed(() =>
    describeBakaReplyMessages(props.messages(), isVisibleBakaMessage),
  );
  const firstVisibleGroupIndex = computed(() => {
    for (const message of props.messages()) {
      const item = messageLayouts().get(message.sequence);
      if (item?.isFirstVisibleInGroup) return item.groupIndex;
    }
    return null;
  });
  return (
    <View
      class={
        props.highlighted && !reduceMotion()
          ? `transition-colors duration-${motion.release} ease-[cubic-bezier(${motion.easeCurve.join(',')})]`
          : undefined
      }
      style={{
        width: '100%',
        paddingTop: props.metrics || useBakaHeader() ? 0 : 8,
        paddingBottom: props.metrics || useBakaHeader() ? 0 : 8,
        gap: props.metrics ? 0 : useBakaHeader() ? 0 : 16,
        borderRadius: radius(12),
        borderTopLeftRadius:
          props.highlighted?.() && props.hideFirstGroupHeader?.() && props.mergedHeaderCollapsed?.()
            ? 0
            : radius(12),
        borderTopRightRadius:
          props.highlighted?.() && props.hideFirstGroupHeader?.() && props.mergedHeaderCollapsed?.()
            ? 0
            : radius(12),
        backgroundColor: props.highlighted?.() ? layered(C.sheet, 'selected') : undefined,
      }}
    >
      <Each of={props.messages()} key={(message) => String(message.sequence)}>
        {(message) => {
          const layout = () => messageLayouts().get(message().sequence);
          const groupWorker = () => {
            const id = layout()?.workerSessionId;
            return id ? props.resolveWorker?.(id) : undefined;
          };
          const hasGroupHeader = () => useBakaHeader() && Boolean(layout()?.isFirstVisibleInGroup);
          const isGroupHeaderMerged = () =>
            Boolean(props.hideFirstGroupHeader?.()) &&
            layout()?.groupIndex === firstVisibleGroupIndex();
          const showGroupHeader = () => hasGroupHeader() && !isGroupHeaderMerged();
          const showGroupRecord = () =>
            showGroupHeader() && Boolean(groupWorker()?.exists()) && !layout()?.groupHasDiscovery;
          const showInlineGroupRecord = () =>
            !useBakaHeader() &&
            Boolean(layout()?.isLastInGroup) &&
            Boolean(groupWorker()?.exists()) &&
            !layout()?.groupHasDiscovery;
          const groupHeaderTimestamp = computed(() => {
            const value = layout()?.groupFirstVisibleAt;
            return isValidMessageTimestamp(value) ? messageTime(value) : '';
          });
          const groupHeaderTimestampTooltip = () => {
            const value = layout()?.groupFirstVisibleAt;
            return isValidMessageTimestamp(value) ? messageDateTime(value) : undefined;
          };
          const isSubsequentGroupStart = () =>
            Boolean(layout()?.isGroupStart) && (layout()?.groupIndex ?? 0) > 0;
          const segments = computed(() => splitSpecMarkdown(message().text));
          const plainText = () => formatBakaMessagePlainText(message());
          const hasText = () => isBakaMessageExportable(message());
          const hasAttachments = () =>
            Boolean(props.sessionId && (message().attachments?.length ?? 0) > 0);
          const hasContent = () => hasText() || hasAttachments() || Boolean(message().discovery);
          const timestamp = computed(() => {
            const value = message().at;
            return isValidMessageTimestamp(value) ? messageTime(value) : '';
          });
          const timestampTooltip = () => {
            const value = message().at;
            return isValidMessageTimestamp(value) ? messageDateTime(value) : undefined;
          };
          const headerShowsThisTime = () => hasGroupHeader() && Boolean(groupHeaderTimestamp());
          const showTimestamp = () =>
            hasContent() && isValidMessageTimestamp(message().at) && !headerShowsThisTime();
          const canReply = () =>
            Boolean(
              props.reply &&
                (hasText() ||
                  hasAttachments() ||
                  Boolean(message().discovery) ||
                  Boolean(message().choices)),
            );
          const showFooter = () => hasText() || showTimestamp() || canReply();
          const isSequenceHighlighted = () => props.highlightedSequence?.() === message().sequence;
          const replyTarget = () => {
            const targetId = message().replyToMessageId;
            if (!targetId) return null;
            return (
              props.resolveReplyTarget?.(targetId) ?? {
                label: tr('You'),
                excerpt: tr('Original message'),
                available: false,
              }
            );
          };
          const runReply = () => {
            if (!props.reply) return;
            props.reply(message(), groupWorker()?.title().trim() || undefined);
          };
          const canExport = () => isMessageExportSupported() && hasText();
          const showExportButton = () => canExport() && !props.multiSelect?.active();
          const selectionId = () => bakaSelectionId(message().sequence);
          const isSelecting = () => Boolean(props.multiSelect?.active() && canExport());
          const isSelected = () =>
            Boolean(isSelecting() && props.multiSelect?.isSelected(selectionId()));
          const exporter = createMessageExporter(
            () => resolveBakaExportMessages(message(), props.conversationTitle?.()),
            props.conversationTitle,
            props.multiSelect
              ? {
                  selectMultiple: {
                    active: () => props.multiSelect!.active(),
                    available: () => isMessageExportSupported() && !props.multiSelect!.active(),
                    enter: () => props.multiSelect!.enter(selectionId()),
                  },
                }
              : undefined,
          );
          const selection = createMessageSelection();
          if (props.scrollTick) {
            let lastTick = props.scrollTick();
            effect(() => {
              const nextTick = props.scrollTick!();
              if (nextTick !== lastTick) {
                lastTick = nextTick;
                selection.dismissFloating();
              }
            });
          }
          const copyText = (text: string) =>
            void writeClipboardText(text).catch(reportClipboardError);
          const copySelection = () => {
            const passage = selection.current();
            return passage ? () => copyText(passage) : null;
          };
          const askQuickQa = () => {
            if (!isQuickQaSelectionAvailable()) return null;
            const passage = selection.current();
            if (!passage || !/\S/.test(passage)) return null;
            return () => {
              if (quickQaSelection.open(passage)) selection.clear();
            };
          };
          const quoteLabel = () =>
            selection.current()?.trim() ? tr('Quote selection') : tr('Quote message');
          const askLabel = () =>
            selection.current()?.trim() ? tr('Ask about the selection beside') : tr('Ask beside');
          const runQuote = (selected: string | null) => {
            if (!props.quote) return;
            const trimmed = selected?.trim();
            const text = trimmed ? selected! : plainText();
            if (!text.trim()) return;
            if (props.quote(message(), text) !== false && trimmed) selection.clear();
          };
          const runComment = (selected: string | null) => {
            if (!props.comment || !selected?.trim()) return;
            if (props.comment(message(), selected) !== false) selection.clear();
          };
          const runAskBeside = (
            selected: string | null,
            pageBounds?: { origin: { y: number } },
          ) => {
            if (!props.askBeside) return;
            const passage = selected?.trim() ? selected! : null;
            if (props.askBeside(message(), passage, pageBounds?.origin.y) !== false)
              selection.clear();
          };
          const quotePress = selection.bindPress(runQuote);
          const askPress = selection.bindPress(runAskBeside);
          const marks = () => props.sideMarks?.(message()) ?? [];
          const specCount = () => segments().filter((seg) => seg.kind === 'spec').length;
          const messageRetrySpec: SpecRetryControl | undefined = props.retrySpec
            ? {
                canSend: props.retrySpec.canSend,
                busy: props.retrySpec.busy,
                send: (prompt) => props.retrySpec!.send(prompt, message()),
              }
            : undefined;
          let messageNode: ViewRef | null = null;
          if (props.registerMessageRef) {
            cleanup(() => {
              if (messageNode) {
                const previous = messageNode;
                messageNode = null;
                props.registerMessageRef!(message().sequence, null, previous);
              }
            });
          }
          const itemBody = (
            <View
              ref={
                props.registerMessageRef
                  ? (node) => {
                      const previous = messageNode;
                      messageNode = node;
                      props.registerMessageRef!(message().sequence, node, previous);
                    }
                  : undefined
              }
              class={
                !reduceMotion()
                  ? `group transition-colors duration-${motion.release} ease-[cubic-bezier(${motion.easeCurve.join(',')})]`
                  : 'group'
              }
              style={{
                position: 'relative',
                width: '100%',
                gap: props.metrics ? 0 : useBakaHeader() ? 0 : 8,
                borderRadius: radius(8),
                paddingHorizontal: isSequenceHighlighted() ? 6 : 0,
                marginHorizontal: isSequenceHighlighted() ? -6 : 0,
                paddingTop: isSequenceHighlighted() ? 4 : 0,
                paddingBottom: (useBakaHeader() ? 24 : 0) + (isSequenceHighlighted() ? 4 : 0),
                marginVertical: isSequenceHighlighted() ? -4 : 0,
                backgroundColor: isSequenceHighlighted() ? layered(C.sheet, 'selected') : undefined,
              }}
            >
              <View style={{ gap: useBakaHeader() ? 6 : 8 }}>
                <If when={Boolean(message().replyToMessageId && replyTarget())}>
                  {() => {
                    const targetId = () => message().replyToMessageId!;
                    const info = () => replyTarget()!;
                    const summary = () =>
                      info().excerpt ? `${info().label} · ${info().excerpt}` : info().label;
                    const replyClipped = signal(false);
                    return (
                      <View
                        style={{
                          borderLeftWidth: 2,
                          borderLeftColor: C.line,
                          paddingLeft: 8,
                          minWidth: 0,
                          maxWidth: '100%',
                        }}
                      >
                        <Button
                          accessibilityLabel={summary()}
                          tooltip={textTooltip(() => (replyClipped() ? summary() : undefined))}
                          onPress={() => props.onJumpToUserMessage?.(targetId())}
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 4,
                            alignSelf: 'flex-start',
                            minWidth: 0,
                            maxWidth: '100%',
                            minHeight: isTouchIdiom() ? 32 : 24,
                            paddingHorizontal: 4,
                            marginHorizontal: -4,
                            paddingVertical: isTouchIdiom() ? 6 : 3,
                            borderRadius: radius(4),
                          }}
                          hoverStyle={quietHoverStyle()}
                          activeStyle={quietActiveStyle()}
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name="reply" size={12} color={C.muted} />
                          <Text
                            onTextLayout={({ lines }) => {
                              const shown = lines
                                .map((line) => line.text)
                                .join('')
                                .replace(/\s/g, '');
                              const full = summary().replace(/\s/g, '');
                              const next = lines.length > 1 || shown.length < full.length;
                              if (replyClipped() !== next) replyClipped.set(next);
                            }}
                            style={[
                              {
                                fontSize: fontSizes.small,
                                lineHeight: 16,
                                color: C.secondary,
                                flexShrink: 1,
                                minWidth: 0,
                              },
                              singleLineText,
                            ]}
                          >
                            {summary()}
                          </Text>
                        </Button>
                      </View>
                    );
                  }}
                </If>
                <View style={{ gap: useBakaHeader() ? 6 : 12 }}>
                  <If when={!!message().discovery}>
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {tr('Proactive discovery')}
                    </Text>
                  </If>
                  <If when={message().text.trim().length > 0}>
                    <Each of={segments()} key={(seg) => seg.key}>
                      {(seg) => {
                        const initialSeg = seg();
                        const segKey = initialSeg.key;
                        const matchKey = `${message().sequence}:${segKey}`;
                        cleanup(() => {
                          if (segmentMatches.delete(matchKey)) reportMatches();
                        });
                        const toc =
                          initialSeg.kind === 'markdown'
                            ? props.bindToc?.(
                                `${bakaPartPrefix(message().sequence)}${initialSeg.key}`,
                                message().sequence * 1e9 + initialSeg.start,
                              )
                            : undefined;
                        if (toc) cleanup(() => toc.dispose());
                        return (
                          <If
                            when={seg().kind === 'spec'}
                            else={
                              <ContextMenu
                                offset={4}
                                margin={8}
                                {...dropdownMotionProps()}
                                popupStyle={floatingStyle()}
                                onOpenChange={({ open }) => selection.holdForMenu(open)}
                                trigger={
                                  <View
                                    ref={(node) => selection.bindArea(segKey, node)}
                                    selectable
                                    onSelectionChange={(event) =>
                                      selection.set(event.text, segKey, {
                                        pageBounds: event.pageBounds,
                                        dragging: event.dragging,
                                      })
                                    }
                                  >
                                    <MessageTextView
                                      ref={toc ? (node) => toc.onRef(node) : undefined}
                                      onHeadingsChange={
                                        toc ? (event) => toc.onHeadingsChange(event) : undefined
                                      }
                                      onVisibleBlocksChange={
                                        toc
                                          ? (event) => toc.onVisibleBlocksChange(event)
                                          : undefined
                                      }
                                      markdown={(() => {
                                        const s = seg();
                                        return s.kind === 'markdown' ? s.text : '';
                                      })()}
                                      extensions={markdownExtensions}
                                      marks={marks().map((mark) => ({
                                        id: mark.id,
                                        title: mark.title,
                                        quotes: [...mark.quotes],
                                        active: mark.open,
                                      }))}
                                      onMarkPress={({ id }) => props.openSide?.(id)}
                                      onMarksMatch={({ ids }) => {
                                        const prev = segmentMatches.get(matchKey);
                                        if (ids.length > 0) {
                                          if (sameIds(prev, ids)) return;
                                          segmentMatches.set(matchKey, ids);
                                        } else {
                                          if (prev === undefined) return;
                                          segmentMatches.delete(matchKey);
                                        }
                                        reportMatches();
                                      }}
                                      renderCustom={(node) =>
                                        node.name === 'maka-theme' ? (
                                          <ThemeCard source={() => node.text ?? ''} />
                                        ) : node.name === 'spec' ? (
                                          <SpecView
                                            retrySpec={messageRetrySpec}
                                            source={() => node.text ?? ''}
                                            sessionId={props.sessionId}
                                            openLink={props.openLink}
                                          />
                                        ) : (
                                          <MermaidView source={() => node.text ?? ''} />
                                        )
                                      }
                                      sourceId={(() => {
                                        const s = seg();
                                        return s.kind === 'markdown' && s.start === 0
                                          ? `baka/${message().sequence}`
                                          : undefined;
                                      })()}
                                      contentStyle={{
                                        rowGap: chatMarkdownBlockGap(Boolean(props.metrics)),
                                      }}
                                      options={{ preserveLineBreaks: true }}
                                      labels={{ table: tr('Markdown table'), copied: tr('Copied') }}
                                      sessionId={props.sessionId}
                                      selection={selection}
                                      onScrollIntent={props.userScroll}
                                      onLinkPress={(event) => {
                                        const target = event.target;
                                        if (!target || target.isLive()) {
                                          void props.openLink(event.url, () =>
                                            target ? target.focus() : false,
                                          );
                                        }
                                      }}
                                      renderImage={
                                        props.sessionId
                                          ? (image, context) => (
                                              <Each
                                                of={[
                                                  props.imageSession?.(image.src) ??
                                                    props.sessionId!,
                                                ]}
                                                key={(id) => id}
                                              >
                                                {(id) => (
                                                  <MarkdownImageView
                                                    image={() => image}
                                                    sessionId={id()}
                                                    linked={context.link != null}
                                                    flow={context.flow}
                                                    lineHeight={context.lineHeight}
                                                  />
                                                )}
                                              </Each>
                                            )
                                          : undefined
                                      }
                                      codeBlockActions={codeBlockActions()}
                                      renderCodeBlockAction={(action) => (
                                        <CodeBlockAction action={action} />
                                      )}
                                      styles={chatMarkdownStyles({
                                        reading: props.metrics
                                          ? secondaryTextStyle
                                          : chatBodyTextStyle(),
                                        color: C.text,
                                        compact: Boolean(props.metrics),
                                      })}
                                    />
                                  </View>
                                }
                              >
                                <If when={copySelection() !== null}>
                                  <MenuItem
                                    accessibilityLabel={tr('Copy selection')}
                                    onSelect={() => copySelection()?.()}
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {tr('Copy selection')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={askQuickQa() !== null}>
                                  <MenuItem
                                    accessibilityLabel={tr('Quick Q&A')}
                                    onSelect={() => askQuickQa()?.()}
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {tr('Quick Q&A')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <MenuItem
                                  accessibilityLabel={tr('Copy message')}
                                  onSelect={() => copyText(plainText())}
                                  style={{ ...menuRowStyle(), minWidth: 160 }}
                                  hoverStyle={menuRowHoverStyle()}
                                  focusStyle={menuRowHoverStyle()}
                                >
                                  <Text style={{ ...captionTextStyle, color: C.text }}>
                                    {tr('Copy message')}
                                  </Text>
                                </MenuItem>
                                <If when={canReply()}>
                                  <MenuItem
                                    accessibilityLabel={tr('Reply')}
                                    onSelect={runReply}
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {tr('Reply')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={canExport()}>
                                  <MessageExportSubmenu exporter={exporter} />
                                </If>
                                <If
                                  when={
                                    !!props.quote && (!!selection.current()?.trim() || hasText())
                                  }
                                >
                                  <MenuItem
                                    accessibilityLabel={quoteLabel()}
                                    onSelect={() => runQuote(selection.current())}
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {quoteLabel()}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={!!props.comment && !!selection.current()?.trim()}>
                                  <MenuItem
                                    accessibilityLabel={tr('Comment on selection…')}
                                    onSelect={() => runComment(selection.current())}
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {tr('Comment on selection…')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={!!props.askBeside}>
                                  <MenuItem
                                    accessibilityLabel={askLabel()}
                                    onSelect={() =>
                                      runAskBeside(
                                        selection.current(),
                                        selection.currentPageBounds(),
                                      )
                                    }
                                    style={{ ...menuRowStyle(), minWidth: 160 }}
                                    hoverStyle={menuRowHoverStyle()}
                                    focusStyle={menuRowHoverStyle()}
                                  >
                                    <Text style={{ ...captionTextStyle, color: C.text }}>
                                      {askLabel()}
                                    </Text>
                                  </MenuItem>
                                </If>
                              </ContextMenu>
                            }
                          >
                            <ContextMenu
                              offset={4}
                              margin={8}
                              {...dropdownMotionProps()}
                              popupStyle={floatingStyle()}
                              trigger={
                                <View>
                                  <SpecView
                                    retrySpec={messageRetrySpec}
                                    card={() => {
                                      const current = seg();
                                      return current.kind === 'spec'
                                        ? { index: current.slot + 1, count: specCount() }
                                        : undefined;
                                    }}
                                    source={() => {
                                      const current = seg();
                                      return current.kind === 'spec' ? current.source : '';
                                    }}
                                    sessionId={props.sessionId}
                                    openLink={props.openLink}
                                  />
                                </View>
                              }
                            >
                              <MenuItem
                                accessibilityLabel={tr('Copy message')}
                                onSelect={() => copyText(plainText())}
                                style={{ ...menuRowStyle(), minWidth: 160 }}
                                hoverStyle={menuRowHoverStyle()}
                                focusStyle={menuRowHoverStyle()}
                              >
                                <Text style={{ ...captionTextStyle, color: C.text }}>
                                  {tr('Copy message')}
                                </Text>
                              </MenuItem>
                              <If when={canReply()}>
                                <MenuItem
                                  accessibilityLabel={tr('Reply')}
                                  onSelect={runReply}
                                  style={{ ...menuRowStyle(), minWidth: 160 }}
                                  hoverStyle={menuRowHoverStyle()}
                                  focusStyle={menuRowHoverStyle()}
                                >
                                  <Text style={{ ...captionTextStyle, color: C.text }}>
                                    {tr('Reply')}
                                  </Text>
                                </MenuItem>
                              </If>
                              <If when={canExport()}>
                                <MessageExportSubmenu exporter={exporter} />
                              </If>
                              <If when={!!props.quote && hasText()}>
                                <MenuItem
                                  accessibilityLabel={tr('Quote message')}
                                  onSelect={() => runQuote(null)}
                                  style={{ ...menuRowStyle(), minWidth: 160 }}
                                  hoverStyle={menuRowHoverStyle()}
                                  focusStyle={menuRowHoverStyle()}
                                >
                                  <Text style={{ ...captionTextStyle, color: C.text }}>
                                    {tr('Quote message')}
                                  </Text>
                                </MenuItem>
                              </If>
                              <If when={!!props.askBeside}>
                                <MenuItem
                                  accessibilityLabel={tr('Ask beside')}
                                  onSelect={() => runAskBeside(null)}
                                  style={{ ...menuRowStyle(), minWidth: 160 }}
                                  hoverStyle={menuRowHoverStyle()}
                                  focusStyle={menuRowHoverStyle()}
                                >
                                  <Text style={{ ...captionTextStyle, color: C.text }}>
                                    {tr('Ask beside')}
                                  </Text>
                                </MenuItem>
                              </If>
                            </ContextMenu>
                          </If>
                        );
                      }}
                    </Each>
                  </If>
                  <If when={!!props.sessionId && (message().attachments?.length ?? 0) > 0}>
                    <ArtifactAttachments
                      sessionId={props.sessionId!}
                      attachments={message().attachments!}
                      preview={props.previewImage}
                      openAttachment={props.openAttachment}
                      userScroll={props.userScroll}
                    />
                  </If>
                  <If when={Boolean(message().choices)}>
                    {() => {
                      const cardKey = () =>
                        bakaChoiceItemKey(message().sequence, message().choices!.id);
                      return (
                        <BakaChoiceCard
                          sessionId={props.sessionId}
                          sequence={message().sequence}
                          choices={() => message().choices!}
                          onSubmit={props.onSubmitChoice}
                          onDismiss={props.onDismissChoice}
                          navigation={
                            props.openChoices
                              ? () =>
                                  resolveBakaChoiceNavPosition(
                                    props.openChoices!(),
                                    message().sequence,
                                    message().choices!.id,
                                  )
                              : undefined
                          }
                          onNavigateChoice={props.onNavigateChoice}
                          highlighted={
                            props.highlightedChoiceKey
                              ? () => props.highlightedChoiceKey!() === cardKey()
                              : undefined
                          }
                          cardRef={
                            props.registerChoiceCardRef
                              ? (node, previous) =>
                                  props.registerChoiceCardRef!(cardKey(), node, previous)
                              : undefined
                          }
                        />
                      );
                    }}
                  </If>
                  <If when={!!message().discovery && !!props.openInvestigation}>
                    <Button
                      accessibilityLabel={tr('Open investigation')}
                      onPress={() =>
                        props.openInvestigation?.(message().discovery!.workerSessionId)
                      }
                      style={{
                        flexDirection: 'row',
                        gap: 6,
                        alignSelf: 'flex-start',
                        alignItems: 'center',
                      }}
                    >
                      <Icon name="split" color={C.accentText} />
                      <Text style={{ ...captionTextStyle, color: C.accentText }}>
                        {tr('Open investigation')}
                      </Text>
                    </Button>
                  </If>
                </View>
              </View>
              <If
                when={props.metrics}
                else={
                  <If when={showFooter()}>
                    <View
                      class={hoverRevealClass({ keepVisible: exporter.menuOpen() })}
                      style={
                        useBakaHeader()
                          ? {
                              position: 'absolute',
                              left:
                                (hasText() || canReply() ? compactCopyInset : 0) +
                                (isSequenceHighlighted() ? 6 : 0),
                              bottom: isSequenceHighlighted() ? 4 : 0,
                              height: 24,
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 4,
                              zIndex: 10,
                            }
                          : {
                              flexDirection: 'row',
                              flexWrap: 'wrap',
                              width: '100%',
                              alignItems: 'center',
                              gap: 4,
                              minWidth: 0,
                              marginLeft:
                                platform.idiom === 'terminal' || (!hasText() && !canReply())
                                  ? 0
                                  : compactCopyInset,
                            }
                      }
                    >
                      <If when={canReply()}>
                        <IconButton compact label={tr('Reply')} icon="reply" onPress={runReply} />
                      </If>
                      <If when={hasText()}>
                        <LocalMessageCopy text={plainText} />
                      </If>
                      <If when={showExportButton()}>
                        <MessageExportButton compact exporter={exporter} />
                      </If>
                      <If when={hasText() && !!props.quote}>
                        <IconButton
                          compact
                          label={quoteLabel()}
                          icon="snippet"
                          focusable={selection.current()?.trim() ? false : undefined}
                          {...quotePress}
                        />
                      </If>
                      <If when={hasText() && !!props.askBeside}>
                        <IconButton
                          compact
                          label={askLabel()}
                          icon="ask"
                          focusable={selection.current()?.trim() ? false : undefined}
                          {...askPress}
                        />
                      </If>
                      <If when={showTimestamp()}>
                        <Text
                          tooltip={textTooltip(timestampTooltip)}
                          style={{
                            color: C.muted,
                            ...menuDetailTextStyle,
                            flexShrink: 1,
                          }}
                        >
                          {timestamp()}
                        </Text>
                      </If>
                    </View>
                  </If>
                }
              >
                <View
                  class={hoverRevealClass({ keepVisible: exporter.menuOpen() })}
                  style={{ marginLeft: compactCopyInset }}
                >
                  <CompactReplyFooter
                    at={message().at}
                    metrics={() => props.metrics!(message().at)}
                    copy={
                      <If when={hasText()}>
                        <LocalMessageCopy text={plainText} />
                      </If>
                    }
                    extra={
                      <If when={showExportButton()}>
                        <MessageExportButton compact exporter={exporter} />
                      </If>
                    }
                  />
                </View>
              </If>
              <If when={platform.idiom !== 'terminal'}>
                <SelectionToolbar
                  selection={selection}
                  onQuote={
                    props.quote
                      ? (passage) => props.quote?.(message(), passage) !== false
                      : undefined
                  }
                  onComment={
                    props.comment
                      ? (passage) => props.comment?.(message(), passage) !== false
                      : undefined
                  }
                  onAsk={
                    props.askBeside
                      ? (passage, anchorTop) => props.askBeside?.(message(), passage, anchorTop)
                      : undefined
                  }
                />
              </If>
            </View>
          );
          const rowContent = props.multiSelect ? (
            <View
              style={{
                alignSelf: 'stretch',
                flexDirection: 'row',
                alignItems: 'flex-start',
                gap: isSelecting() ? 8 : 0,
                borderRadius: radius(12),
                backgroundColor: isSelected() ? C.accent + '12' : undefined,
                paddingHorizontal: isSelecting() ? 6 : 0,
                marginHorizontal: isSelecting() ? -6 : 0,
              }}
            >
              <If when={isSelecting()}>
                <MessageSelectCheckbox
                  selected={isSelected}
                  disabled={props.multiSelect!.busy()}
                  onToggle={() => props.multiSelect!.toggle(selectionId())}
                  style={{ marginTop: 2 }}
                />
              </If>
              <View style={{ flex: 1, minWidth: 0 }}>{itemBody}</View>
            </View>
          ) : (
            itemBody
          );
          const inlineRecordLabel = () => formatRecordLabel(groupWorker()?.title().trim() ?? '');
          return (
            <View
              style={{
                width: '100%',
                paddingTop: useBakaHeader() && isSubsequentGroupStart() ? 8 : 0,
                gap: showGroupHeader() ? 6 : 0,
              }}
            >
              <If when={showGroupHeader()}>
                <BakaReplyHeader
                  showRecord={showGroupRecord}
                  recordLabel={inlineRecordLabel}
                  workerTitle={() => groupWorker()?.title().trim() ?? ''}
                  openWorker={() => groupWorker()?.open()}
                  timestamp={groupHeaderTimestamp}
                  timestampTooltip={groupHeaderTimestampTooltip}
                  paneWidth={props.paneWidth}
                />
              </If>
              {rowContent}
              <If when={showInlineGroupRecord()}>
                <View
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    minWidth: 0,
                    marginTop: 6,
                    marginHorizontal: platform.idiom === 'terminal' ? 0 : -8,
                  }}
                >
                  <Button
                    accessibilityLabel={inlineRecordLabel()}
                    style={{
                      ...controlStyle(),
                      paddingHorizontal: disclosureInset(0),
                      flex: 1,
                      minWidth: 0,
                      flexDirection: 'row',
                      justifyContent: 'flex-start',
                      alignItems: 'center',
                      gap: DISCLOSURE_GAP,
                    }}
                    hoverStyle={quietHoverStyle()}
                    activeStyle={quietActiveStyle()}
                    focusStyle={quietFocusStyle()}
                    onPress={() => groupWorker()?.open()}
                  >
                    <View
                      style={
                        platform.idiom === 'terminal'
                          ? { flexShrink: 0 }
                          : {
                              width: DISCLOSURE_LEADING_SLOT,
                              height: DISCLOSURE_LEADING_SLOT,
                              flexShrink: 0,
                              alignItems: 'center',
                              justifyContent: 'center',
                            }
                      }
                    >
                      <Icon name="split" color={C.accentText} />
                    </View>
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.accentText, flex: 1, minWidth: 0 },
                        singleLineText,
                      ]}
                    >
                      {inlineRecordLabel()}
                    </Text>
                  </Button>
                </View>
              </If>
            </View>
          );
        }}
      </Each>
      <If when={props.replyNotes !== undefined && !props.metrics}>{props.replyNotes?.(marked)}</If>
    </View>
  );
}

/** Shown under a finished Turn that ended without a message and without going to sleep. */
export function BakaNote(props: { text: () => string }) {
  return (
    <View style={{ paddingVertical: 8 }}>
      <Text style={{ ...captionTextStyle, color: C.muted }}>{props.text()}</Text>
    </View>
  );
}
