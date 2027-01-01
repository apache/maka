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
import { ContextMenu, MenuItem, type TextViewRef } from 'nsh/base';
import { CodeBlockAction, codeBlockActions } from './codeBlockLook';
import { ArtifactAttachments, type AttachmentFilePreview } from './Attachments';
import type { ImagePreview } from './ImageThumbnail';
import { MarkdownImageView } from './MarkdownImage';
import { markdownImageId } from './bodyImageGalleryCore';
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
import {
  bakaPartPrefix,
  bakaReplyHeaders,
  canReplyToBakaMessage,
  isVisibleBakaMessage,
} from './bakaTranscriptCore';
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
import { BakaComputer } from './BakaTaskHeader';
import type { ScopedSessionRef } from './scopedRoots';
import { BakaAvatarView } from './BakaSidebarAvatar';
import { defaultBakaAppearance } from './bakaAppearance';
import { useHost } from './host';
export { BakaWorking } from './BakaWorking';
import { splitSpecMarkdown, type SpecRetryControl } from './spec/session.ts';
import {
  EMPTY_FIND_RANGES,
  type BindSearchHighlight,
  type FindTextRange,
} from './conversationFindCore';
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
import { CARD_GAP, CONTROL_RADIUS } from './sideCardLayout';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  IconButton,
  Tooltip,
  dropdownMotionConfig,
  layeredColor,
  lookRadius,
  outerConcentricRadius,
  resolveButtonRecipe,
  resolveFloatingSurfaceStyle,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveReadingTextStyle,
  useResolvedTheme,
  useUiShared,
} from '@maka-agent/ui';
import { appearance } from './appearance';
import { useBakaNavigation } from './bakaNavigation';

const SINGLE_LINE_TEXT = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;

export function BakaHandoffCard(props: { handoff: NonNullable<BakaTranscriptMessage['handoff']> }) {
  const theme = () => useResolvedTheme();
  const navigation = useBakaNavigation();
  const host = useHost();
  const ref = (): ScopedSessionRef => ({
    rootId: props.handoff.rootId ?? host.rootId,
    sessionId: props.handoff.sessionId,
    kind: 'agent',
  });
  const online = () => navigation!.work.online(ref().rootId);
  const title = () => props.handoff.title?.trim() || tr('Untitled conversation');
  const summary = computed(() => props.handoff.summary?.trim().replace(/\s+/g, ' '));
  const controlRadius = () => (theme().terminal ? 0 : lookRadius(theme().look, CONTROL_RADIUS));
  const secondaryLineStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  return (
    <View
      style={{
        width: '100%',
        backgroundColor: theme().surfaces.group.background,
        borderWidth: theme().geometry.lineWidth,
        borderColor: theme().colors.lineSoft,
        borderRadius: theme().terminal ? 0 : outerConcentricRadius(controlRadius(), CARD_GAP),
        padding: CARD_GAP - theme().geometry.lineWidth,
        gap: CARD_GAP,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: CARD_GAP }}>
        <Icon name="conversation" size={16} color={theme().surfaces.group.foregrounds.secondary} />
        <View style={{ flex: 1, minWidth: 0, paddingVertical: 4 }}>
          <Text
            tooltip={<Tooltip content={title()} />}
            style={{
              ...secondaryLineStyle(),
              ...SINGLE_LINE_TEXT,
              fontWeight: FONT_WEIGHTS.semibold,
              color: theme().surfaces.group.foregrounds.text,
            }}
          >
            {title()}
          </Text>
          <If when={summary()}>
            <Text
              tooltip={<Tooltip content={summary()} />}
              style={{
                ...secondaryLineStyle(),
                ...SINGLE_LINE_TEXT,
                color: theme().surfaces.group.foregrounds.secondary,
              }}
            >
              {summary()}
            </Text>
          </If>
        </View>
        <If when={navigation}>
          <BakaComputer work={navigation!.work} rootId={ref().rootId} />
        </If>
        <If when={navigation && online() && navigation.canOpenBeside(ref())}>
          <IconButton
            emphasis="quiet"
            surface="group"
            icon="split"
            label={tr('Open beside')}
            onPress={() => navigation!.work.openBeside(ref())}
          />
        </If>
      </View>
      <If when={navigation}>
        <Button
          emphasis="default"
          surface="group"
          label={tr('Open chat')}
          style={{
            alignSelf: 'flex-end',
            borderRadius: controlRadius(),
          }}
          disabled={!online()}
          onPress={() => navigation!.work.openMember(ref())}
        />
      </If>
    </View>
  );
}

export type MergedBakaHeaderProps = {
  timestamp: () => string;
  timestampTooltip: () => string | undefined;
  paneWidth?: () => number;
  highlighted?: () => boolean;
};

export function createMergedBakaHeaderProps(options: {
  messages: () => readonly BakaTranscriptMessage[];
  sessionId?: string;
  paneWidth?: () => number;
  highlighted?: (firstVisibleSequence: number | null) => boolean;
}): MergedBakaHeaderProps {
  const isVisible = (message: BakaTranscriptMessage) =>
    isVisibleBakaMessage(message, options.sessionId);
  const firstGroup = computed(() => firstVisibleBakaGroupHeader(options.messages(), isVisible));
  const timestamp = computed(() => {
    const value = firstGroup()?.firstVisibleAt;
    return isValidMessageTimestamp(value) ? messageTime(value) : '';
  });
  return {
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
    workerResult?: () => BakaTranscriptMessage['workerResult'];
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
      hasInlineSummary: hasInlineSummary(),
      hasTrailing: hasTrailing(),
    }),
  );
  const worker = () => props.workerResult?.();
  const name = () => {
    const result = worker();
    return result
      ? `${tr('Agent')} · ${result.title.trim() || result.sessionId}`
      : appearance().displayName || tr('Baka');
  };
  const nameTooltip = () => {
    const result = worker();
    return result ? `${name()}\n${result.rootId} / ${result.sessionId} · ${result.runId}` : name();
  };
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
        <If
          when={worker()}
          else={
            <BakaAvatarView
              appearance={appearance()}
              state={work?.visualState(host.rootId) ?? 'idle'}
              size={20}
            />
          }
        >
          <Icon name="conversation" size={18} color={useResolvedTheme().colors.secondary} />
        </If>
        <Text
          tooltip={<Tooltip content={nameTooltip()} />}
          style={{
            ...SINGLE_LINE_TEXT,
            flexShrink: 1,
            minWidth: 0,
            fontSize: FONT_SIZES.secondary,
            lineHeight: 18,
            fontWeight: FONT_WEIGHTS.semibold,
            color: useResolvedTheme().colors.text,
          }}
        >
          {name()}
        </Text>
        <If when={Boolean(props.timestamp())}>
          <Text
            tooltip={<Tooltip content={props.timestampTooltip()} />}
            style={{
              fontSize: FONT_SIZES.small,
              lineHeight: 18,
              color: useResolvedTheme().colors.muted,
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
      <If when={headerLayout().stackSummary}>
        <View style={{ flexDirection: 'row', alignItems: 'center', minWidth: 0 }}>
          {props.inlineSummary!()}
        </View>
      </If>
    </View>
  );
}

/** Messages the Baka sent with `SendUser`, shown as its reply in the Chat view. */
export function BakaReply(props: {
  floating?: boolean;
  editNote?: (note: string) => Promise<string | null>;
  messages: () => BakaTranscriptMessage[];
  bakaChat?(): boolean;
  hideFirstGroupHeader?(): boolean;
  mergedHeaderCollapsed?(): boolean;
  paneWidth?(): number;
  retrySpec?: {
    canSend(): boolean;
    busy?(): boolean;
    send(prompt: string, message: BakaTranscriptMessage): boolean | Promise<boolean>;
  };
  bindToc?: BindTextViewToc;
  bindSearch?: BindSearchHighlight;
  sessionId?: string;
  imageSession?(target: string): string;
  metrics?(at: number): ReturnType<typeof replyMetrics>;
  openLink(target: string, restoreFocus: () => boolean): Promise<void>;
  userScroll(): void;
  quote?(message: BakaTranscriptMessage, text: string): boolean | void;
  /** Reply to this specific Baka message (sets single-target reply bar in Composer). */
  reply?(message: BakaTranscriptMessage): boolean | void;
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
  conversationTitle?: () => string | undefined;
  multiSelect?: MessageMultiSelectHandle;
  highlighted?: () => boolean;
  previewImage?(image: ImagePreview): void;
  openAttachment?(attachment: AttachmentFilePreview): void;
  galleryOwner?: (sequence: number) => string | undefined;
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
  const theme = () => useResolvedTheme();
  const shared = useUiShared();
  const isTouch = () => shared.isTouchIdiom();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const highlightBg = () => {
    const t = theme();
    return layeredColor(
      t.surfaces.sheet.background,
      t.colors.text,
      'selected',
      t.dark,
      t.highContrast,
    );
  };
  const quietPanelFg = (role: 'muted' | 'secondary' | 'accentText') => {
    const t = theme();
    const bg = t.surfaces.panel.background;
    const btn = resolveButtonRecipe(t, { emphasis: 'quiet', size: 'sm', surface: 'panel' });
    return resolveReadableToneAcross(
      t.surfaces.panel.foregrounds[role],
      [
        bg,
        resolveOpaqueLayer(btn.hoverBackgroundColor, bg),
        resolveOpaqueLayer(btn.pressBackgroundColor, bg),
      ],
      t,
    );
  };
  const menuTextFg = () => {
    const t = theme();
    const bg = t.surfaces.floating.background;
    return resolveReadableToneAcross(
      t.surfaces.floating.foregrounds.text,
      [bg, resolveOpaqueLayer(t.surfaces.floating.states.hover, bg)],
      t,
    );
  };
  const useBakaHeader = () => Boolean(props.bakaChat?.()) && !props.metrics;
  const headers = computed(() => bakaReplyHeaders(props.messages(), props.sessionId));
  return (
    <View
      class={
        props.highlighted && !reduceMotion()
          ? `transition-colors duration-${theme().motion.release} ease-[cubic-bezier(${theme().motion.easeCurve.join(',')})]`
          : undefined
      }
      style={{
        width: '100%',
        paddingTop: props.metrics || useBakaHeader() ? 0 : 8,
        paddingBottom: props.metrics || useBakaHeader() ? 0 : 8,
        gap: props.metrics ? 0 : useBakaHeader() ? 0 : 16,
        borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 12),
        borderTopLeftRadius:
          props.highlighted?.() && props.hideFirstGroupHeader?.() && props.mergedHeaderCollapsed?.()
            ? 0
            : theme().terminal
              ? 0
              : lookRadius(theme().look, 12),
        borderTopRightRadius:
          props.highlighted?.() && props.hideFirstGroupHeader?.() && props.mergedHeaderCollapsed?.()
            ? 0
            : theme().terminal
              ? 0
              : lookRadius(theme().look, 12),
        backgroundColor: props.highlighted?.() ? highlightBg() : undefined,
      }}
    >
      <Each of={props.messages()} key={(message) => String(message.sequence)}>
        {(message) => {
          const header = () =>
            (useBakaHeader() || !!message().workerResult) && headers().get(message().sequence);
          const segments = computed(() => splitSpecMarkdown(message().text));
          const plainText = () => formatBakaMessagePlainText(message());
          const hasText = () => isBakaMessageExportable(message());
          const timestamp = computed(() => {
            const value = message().at;
            return isValidMessageTimestamp(value) ? messageTime(value) : '';
          });
          const timestampTooltip = () => {
            const value = message().at;
            return isValidMessageTimestamp(value) ? messageDateTime(value) : undefined;
          };
          const showTimestamp = () =>
            !header() &&
            isValidMessageTimestamp(message().at) &&
            isVisibleBakaMessage(message(), props.sessionId);
          const canReply = () =>
            Boolean(props.reply && canReplyToBakaMessage(message(), props.sessionId));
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
            props.reply?.(message());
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
            let lastTick = untracked(props.scrollTick);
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
                  ? `group transition-colors duration-${theme().motion.release} ease-[cubic-bezier(${theme().motion.easeCurve.join(',')})]`
                  : 'group'
              }
              style={{
                position: 'relative',
                width: '100%',
                gap: props.metrics ? 0 : useBakaHeader() ? 0 : 8,
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 8),
                paddingHorizontal: isSequenceHighlighted() ? 6 : 0,
                marginHorizontal: isSequenceHighlighted() ? -6 : 0,
                paddingTop: isSequenceHighlighted() ? 4 : 0,
                paddingBottom: (useBakaHeader() ? 24 : 0) + (isSequenceHighlighted() ? 4 : 0),
                marginVertical: isSequenceHighlighted() ? -4 : 0,
                backgroundColor: isSequenceHighlighted() ? highlightBg() : undefined,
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
                          borderLeftColor: theme().colors.line,
                          paddingLeft: 8,
                          minWidth: 0,
                          maxWidth: '100%',
                        }}
                      >
                        <Button
                          emphasis="quiet"
                          size="sm"
                          surface="panel"
                          accessibilityLabel={summary()}
                          tooltip={<Tooltip content={replyClipped() ? summary() : undefined} />}
                          onPress={() => props.onJumpToUserMessage?.(targetId())}
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 4,
                            alignSelf: 'flex-start',
                            minWidth: 0,
                            maxWidth: '100%',
                            minHeight: isTouch() ? 32 : 24,
                            paddingHorizontal: 4,
                            marginHorizontal: -4,
                            paddingVertical: isTouch() ? 6 : 3,
                            borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 4),
                          }}
                        >
                          <Icon name="reply" size={12} color={quietPanelFg('muted')} />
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
                                fontSize: FONT_SIZES.small,
                                lineHeight: 16,
                                color: quietPanelFg('secondary'),
                                flexShrink: 1,
                                minWidth: 0,
                              },
                              SINGLE_LINE_TEXT,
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
                    <Text style={{ ...captionStyle(), color: theme().colors.muted }}>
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
                        const textViewNode = signal<TextViewRef | null>(null);
                        const partKey = `${bakaPartPrefix(message().sequence)}${initialSeg.key}`;
                        const toc =
                          initialSeg.kind === 'markdown'
                            ? props.bindToc?.(partKey, message().sequence * 1e9 + initialSeg.start)
                            : undefined;
                        if (toc) cleanup(() => toc.dispose());
                        const currentBindSearch = computed(() => props.bindSearch);
                        const searchPart = computed(() => {
                          const currentSeg = seg();
                          if (currentSeg.kind !== 'markdown') return undefined;
                          const bind = currentBindSearch();
                          if (!bind) return undefined;
                          const bound = bind(
                            `${bakaPartPrefix(message().sequence)}${currentSeg.key}`,
                          );
                          cleanup(() => bound.dispose());
                          return bound;
                        });
                        effect(() => {
                          const bound = searchPart();
                          const node = textViewNode();
                          if (!bound) return;
                          untracked(() => {
                            bound.onRef(node);
                          });
                        });
                        return (
                          <If
                            when={seg().kind === 'spec'}
                            else={
                              <ContextMenu
                                offset={4}
                                margin={8}
                                {...dropdownMotionConfig(theme())}
                                popupStyle={resolveFloatingSurfaceStyle(theme())}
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
                                      ref={(node) => {
                                        textViewNode.set(node);
                                        toc?.onRef(node);
                                      }}
                                      onHeadingsChange={
                                        toc ? (event) => toc.onHeadingsChange(event) : undefined
                                      }
                                      onVisibleBlocksChange={
                                        toc
                                          ? (event) => toc.onVisibleBlocksChange(event)
                                          : undefined
                                      }
                                      searchMatches={
                                        (searchPart()?.ranges() ??
                                          EMPTY_FIND_RANGES) as FindTextRange[]
                                      }
                                      searchMatchesVersion={searchPart()?.version() ?? null}
                                      currentSearchMatch={searchPart()?.current() ?? null}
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
                                          ? (image, context) => {
                                              const linked = context.link != null;
                                              const imageIndex =
                                                typeof context.index === 'number'
                                                  ? context.index
                                                  : -1;
                                              const galleryId =
                                                !linked && imageIndex >= 0
                                                  ? () => {
                                                      const owner = props.galleryOwner?.(
                                                        message().sequence,
                                                      );
                                                      return owner
                                                        ? markdownImageId(
                                                            owner,
                                                            segKey,
                                                            imageIndex,
                                                            image.src,
                                                          )
                                                        : undefined;
                                                    }
                                                  : undefined;
                                              return (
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
                                                      linked={linked}
                                                      flow={context.flow}
                                                      lineHeight={context.lineHeight}
                                                      galleryId={galleryId}
                                                    />
                                                  )}
                                                </Each>
                                              );
                                            }
                                          : undefined
                                      }
                                      codeBlockActions={codeBlockActions()}
                                      renderCodeBlockAction={(action) => (
                                        <CodeBlockAction action={action} />
                                      )}
                                      styles={chatMarkdownStyles({
                                        reading: props.metrics
                                          ? captionStyle()
                                          : resolveReadingTextStyle(theme(), {
                                              chatLineSpacing: appearance.chatLineSpacing(),
                                              includeLetterSpacing: false,
                                            }),
                                        color: theme().colors.text,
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
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                      {tr('Copy selection')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={askQuickQa() !== null}>
                                  <MenuItem
                                    accessibilityLabel={tr('Quick Q&A')}
                                    onSelect={() => askQuickQa()?.()}
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                      {tr('Quick Q&A')}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <MenuItem
                                  accessibilityLabel={tr('Copy message')}
                                  onSelect={() => copyText(plainText())}
                                  style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                  hoverStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                  focusStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                >
                                  <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                    {tr('Copy message')}
                                  </Text>
                                </MenuItem>
                                <If when={canReply()}>
                                  <MenuItem
                                    accessibilityLabel={tr('Reply')}
                                    onSelect={runReply}
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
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
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                      {quoteLabel()}
                                    </Text>
                                  </MenuItem>
                                </If>
                                <If when={!!props.comment && !!selection.current()?.trim()}>
                                  <MenuItem
                                    accessibilityLabel={tr('Comment on selection…')}
                                    onSelect={() => runComment(selection.current())}
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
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
                                    style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                    hoverStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                    focusStyle={{
                                      backgroundColor: theme().surfaces.floating.states.hover,
                                    }}
                                  >
                                    <Text style={{ ...captionStyle(), color: menuTextFg() }}>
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
                              {...dropdownMotionConfig(theme())}
                              popupStyle={resolveFloatingSurfaceStyle(theme())}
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
                                style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                hoverStyle={{
                                  backgroundColor: theme().surfaces.floating.states.hover,
                                }}
                                focusStyle={{
                                  backgroundColor: theme().surfaces.floating.states.hover,
                                }}
                              >
                                <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                  {tr('Copy message')}
                                </Text>
                              </MenuItem>
                              <If when={canReply()}>
                                <MenuItem
                                  accessibilityLabel={tr('Reply')}
                                  onSelect={runReply}
                                  style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                  hoverStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                  focusStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                >
                                  <Text style={{ ...captionStyle(), color: menuTextFg() }}>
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
                                  style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                  hoverStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                  focusStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                >
                                  <Text style={{ ...captionStyle(), color: menuTextFg() }}>
                                    {tr('Quote message')}
                                  </Text>
                                </MenuItem>
                              </If>
                              <If when={!!props.askBeside}>
                                <MenuItem
                                  accessibilityLabel={tr('Ask beside')}
                                  onSelect={() => runAskBeside(null)}
                                  style={{ ...resolveMenuRowStyle(theme()), minWidth: 160 }}
                                  hoverStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                  focusStyle={{
                                    backgroundColor: theme().surfaces.floating.states.hover,
                                  }}
                                >
                                  <Text style={{ ...captionStyle(), color: menuTextFg() }}>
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
                      galleryOwner={() => props.galleryOwner?.(message().sequence)}
                      attachments={message().attachments!}
                      preview={props.previewImage}
                      openAttachment={props.openAttachment}
                      userScroll={props.userScroll}
                    />
                  </If>
                  <If when={message().handoff}>
                    <BakaHandoffCard handoff={message().handoff!} />
                  </If>
                  <If when={Boolean(message().choices)}>
                    {() => {
                      const cardKey = () =>
                        bakaChoiceItemKey(message().sequence, message().choices!.id);
                      return (
                        <BakaChoiceCard
                          floating={props.floating}
                          editNote={props.editNote}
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
                      emphasis="quiet"
                      size="sm"
                      surface="panel"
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
                      <Icon name="split" color={quietPanelFg('accentText')} />
                      <Text style={{ ...captionStyle(), color: quietPanelFg('accentText') }}>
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
                      class={
                        useBakaHeader()
                          ? 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100'
                          : theme().terminal || isTouch()
                            ? undefined
                            : 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100'
                      }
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
                                theme().terminal || (!hasText() && !canReply())
                                  ? 0
                                  : compactCopyInset,
                            }
                      }
                    >
                      <If when={canReply()}>
                        <IconButton
                          emphasis="quiet"
                          size="sm"
                          surface="panel"
                          label={tr('Reply')}
                          icon="reply"
                          onPress={runReply}
                        />
                      </If>
                      <If when={hasText()}>
                        <LocalMessageCopy text={plainText} />
                      </If>
                      <If when={showExportButton()}>
                        <MessageExportButton compact exporter={exporter} />
                      </If>
                      <If when={hasText() && !!props.quote}>
                        <IconButton
                          emphasis="quiet"
                          size="sm"
                          surface="panel"
                          label={quoteLabel()}
                          icon="snippet"
                          focusable={selection.current()?.trim() ? false : undefined}
                          {...quotePress}
                        />
                      </If>
                      <If when={hasText() && !!props.askBeside}>
                        <IconButton
                          emphasis="quiet"
                          size="sm"
                          surface="panel"
                          label={askLabel()}
                          icon="ask"
                          focusable={selection.current()?.trim() ? false : undefined}
                          {...askPress}
                        />
                      </If>
                      <If when={showTimestamp()}>
                        <Text
                          tooltip={<Tooltip content={timestampTooltip()} />}
                          style={{
                            color: theme().colors.muted,
                            ...resolveMenuDetailTextStyle(theme()),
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
                  class="opacity-0 group-hover:opacity-100 group-focus-within:opacity-100"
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
                borderRadius: theme().terminal ? 0 : lookRadius(theme().look, 12),
                backgroundColor: isSelected() ? theme().states.selected : undefined,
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
          return (
            <View
              style={{
                width: '100%',
                paddingTop: header() === 'subsequent' ? 8 : 0,
                gap: header() ? 6 : 0,
              }}
            >
              <If when={header() && !(header() === 'first' && props.hideFirstGroupHeader?.())}>
                <BakaReplyHeader
                  workerResult={() => message().workerResult}
                  paneWidth={props.paneWidth}
                  timestamp={timestamp}
                  timestampTooltip={timestampTooltip}
                />
              </If>
              {rowContent}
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
  const theme = () => useResolvedTheme();
  return (
    <View style={{ paddingVertical: 8 }}>
      <Text
        style={{
          fontSize: FONT_SIZES.secondary,
          lineHeight: theme().terminal ? 16 : 20,
          color: theme().colors.muted,
        }}
      >
        {props.text()}
      </Text>
    </View>
  );
}
