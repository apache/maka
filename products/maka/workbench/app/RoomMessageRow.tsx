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
  createAnimatedValue,
  Easing,
  effect,
  keymap,
  platform,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
  type Signal,
} from 'nsh';
import { ContextMenu } from 'nsh/base';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Menu,
  MenuItem,
  Tooltip,
  dropdownMotionConfig,
  floatingSurfaceStyle,
  resolveControlFocusStyle,
  resolveControlShadowStyle,
  resolveHoverRevealClass,
  resolveReadingTextStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  withAlpha,
} from '@maka-agent/ui';
import type { AgentRoomMessage } from '../../../../packages/plugin-sdk/src/index.js';
import { HistoryAttachments, type AttachmentFilePreview } from './Attachments';
import { Icon } from './Icon';
import type { ImagePreview } from './ImageThumbnail';
import { LoadingIndicator } from './Loading';
import { DayDivider, NewDivider, type DayLabel } from './TimelineDividers';
import { isCopyableLinkUrl, openInlineLinkContextMenu } from './LinkContextMenu';
import {
  searchMatchBackground,
  splitHighlightRuns,
  type BindSearchHighlight,
  type PreviewSearchHighlighter,
  type SegmentSearchHighlight,
} from './conversationFindCore';
import { MarkdownBody } from './MarkdownBody';
import { hasOpenModalSurface } from './ModalDialog';
import { RichInput } from './RichInput';
import { isInvitationOnly } from './RoomInviteCard';
import { UserMessageBody, userMessagePreviewText } from './UserMessageBody';
import { reportClipboardError, writeClipboardText } from './MessageCopy';
import {
  createMessageExporter,
  isMessageExportSupported,
  MessageExportSubmenu,
  resolveRoomExportMessages,
} from './MessageExportMenu';
import { isRoomMessageExportable } from './messageExportSelectionCore';
import { MessageSelectCheckbox, type MessageMultiSelectHandle } from './MessageSelectionBar';
import { createMessageSelection } from './messageSelection';
import { isQuickQaSelectionAvailable } from './quickQaAvailability';
import { quickQaSelection } from './quickQaSelection';
import { RoomAvatar } from './RoomAvatar';
import { RoomDeliveryStrip, RoomMentionStrip, roomAuthorName } from './RoomPanels';
import {
  defaultDoubleClickReaction,
  quickReactionChoices,
  recordRecentReaction,
  RoomQuickReactBar,
  RoomReactionStrip,
} from './RoomReactions';
import { messageDateTime, messageTime } from './localDayClock';
import { tr } from './locale';
import {
  formatRoomPreviewText,
  isOwnRoomMessage,
  roomAuthorMember,
  roomInlineSegments,
  roomStoppableDeliveries,
  visibleRoomMessageMentions,
} from './roomMessage';
import { createJumpHighlightValue, motionEnabled, runJumpHighlight } from './roomMotion';
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const ROOM_EASE_OUT = [0.16, 1, 0.3, 1] as const;

export function RoomMessageRow(props: {
  guest?: { membershipId: string };
  sessionId: string;
  through(): number;
  message(): AgentRoomMessage;
  isFirst(): boolean;
  isContinuation(): boolean;
  showDateDivider(): boolean;
  showNewDivider?(): boolean;
  dayLabel(): DayLabel;
  isLive(): boolean;
  isHighlighted(): boolean;
  highlightTick(): number;
  bindSearch?: BindSearchHighlight;
  highlightPreview?: PreviewSearchHighlighter;
  isExpanded?(): boolean;
  setExpanded?(value: boolean): void;
  isEditing(): boolean;
  isSavingEdit?(): boolean;
  editDraft(): string;
  setEditDraft(value: string): void;
  inspecting(): string | null;
  repliedMessage(): AgentRoomMessage | undefined;
  name(id: string): string;
  avatarId?(id: string): string | undefined;
  burstFor(emoji: string): number;
  onBurstDone?(emoji: string): void;
  onLiveAnimated?(messageId: string): void;
  onError?(reason: unknown): void;
  onReply(message: AgentRoomMessage): void;
  onJump(messageId: string): void;
  onReact(messageId: string, emoji: string): void;
  onTogglePin(messageId: string, pinned: boolean): void;
  onStartEdit(message: AgentRoomMessage): void;
  onSaveEdit(): void;
  onCancelEdit(): void;
  onDelete(messageId: string): void;
  onOpenAgent(id: string): void;
  onOpenLink(target: string, restoreFocus: () => boolean): Promise<void>;
  onPreviewImage(image: ImagePreview): void;
  onOpenAttachment?(attachment: AttachmentFilePreview): void;
  galleryOwner?: string | (() => string | undefined);
  onUserScroll(): void;
  onStop?: (messageId: string) => void;
  isStopping?: () => boolean;
  /** A message the Host has not posted yet: no actions, and progress in place of the time. */
  sending?: boolean;
  roomTitle?: () => string | undefined;
  multiSelect?: MessageMultiSelectHandle;
}) {
  const pickerOpen = signal(false);
  const editFocused = signal(false);
  const localExpanded = signal(false);
  const readExpanded = () => (props.isExpanded ? props.isExpanded() : localExpanded());
  const writeExpanded = (value: boolean) => {
    if (props.setExpanded) props.setExpanded(value);
    else localExpanded.set(value);
  };
  const expanded = Object.assign(() => readExpanded(), {
    set: writeExpanded,
    update: (fn: (value: boolean) => boolean) => writeExpanded(fn(readExpanded())),
    peek: () => readExpanded(),
  }) as unknown as Signal<boolean>;
  const selection = createMessageSelection();
  const canExport = () =>
    isMessageExportSupported() &&
    isRoomMessageExportable(props.message(), { sending: props.sending });
  const isSelecting = () => Boolean(props.multiSelect?.active() && canExport());
  const isSelected = () =>
    Boolean(isSelecting() && props.multiSelect?.isSelected(props.message().id));
  const exporter = createMessageExporter(
    () =>
      resolveRoomExportMessages(props.message(), {
        resolveSessionName: props.name,
        roomTitle: props.roomTitle?.(),
      }),
    props.roomTitle,
    props.multiSelect
      ? {
          selectMultiple: {
            active: () => props.multiSelect!.active(),
            available: () => isMessageExportSupported() && !props.multiSelect!.active(),
            enter: () => props.multiSelect!.enter(props.message().id),
          },
        }
      : undefined,
  );
  const highlight = createJumpHighlightValue();
  const theme = () => useResolvedTheme();
  const captionStyle = () => ({
    fontSize: FONT_SIZES.secondary,
    lineHeight: theme().terminal ? 16 : 20,
  });
  const enterProgress = createAnimatedValue(1);
  const enterStyle = {
    opacity: enterProgress,
    transform: [
      { translateY: enterProgress.interpolate({ inputRange: [0, 1], outputRange: [6, 0] }) },
    ],
  };
  let lastMessageId: string | null = null;
  let lastHighlightTick = 0;
  let cancelHighlight: (() => void) | null = null;

  // Reset per-row transient state when a virtualized <List> cell is recycled for another message.
  effect(() => {
    const id = props.message().id;
    const isLive = untracked(props.isLive);
    if (id === lastMessageId) return;
    const recycled = lastMessageId !== null;
    lastMessageId = id;
    if (recycled) {
      pickerOpen.set(false);
      editFocused.set(false);
      if (!props.setExpanded) localExpanded.set(false);
      selection.clear();
      cancelHighlight?.();
      cancelHighlight = null;
      highlight.stop();
      highlight.set(0);
      lastHighlightTick = 0;
    }
    enterProgress.stop();
    if (isLive) {
      props.onLiveAnimated?.(id);
      if (motionEnabled()) {
        enterProgress.set(0);
        void enterProgress.timing(1, {
          duration: 200,
          easing: Easing.bezier(...ROOM_EASE_OUT),
        });
      } else {
        enterProgress.set(1);
      }
    } else {
      enterProgress.set(1);
    }
  });

  effect(() => {
    const tick = props.highlightTick();
    if (props.isHighlighted() && tick > 0 && tick !== lastHighlightTick) {
      lastHighlightTick = tick;
      cancelHighlight?.();
      cancelHighlight = runJumpHighlight(highlight);
    }
  });

  cleanup(() => {
    cancelHighlight?.();
    cancelHighlight = null;
    highlight.stop();
    enterProgress.stop();
  });

  const own = () => isOwnRoomMessage(props.message(), props.guest?.membershipId);
  const isHuman = () => {
    const kind = props.message().author.kind;
    return kind === 'human' || kind === 'guest_human' || kind === 'remote_human';
  };
  const isDeleted = () => Boolean(props.message().deletedAt);
  const structuredMentions = computed(() =>
    isDeleted()
      ? []
      : visibleRoomMessageMentions({
          text: props.message().content.text,
          mentions: props.message().mentions,
        }),
  );
  const hasStoppableDeliveries = () =>
    !props.guest &&
    !isDeleted() &&
    Boolean(props.onStop) &&
    roomStoppableDeliveries(props.message().deliveryStates).length > 0;
  const inlineSegments = computed(() =>
    isHuman() ? roomInlineSegments(props.message().content.text) : null,
  );
  const ownMarkdownVirtualized = computed(
    () =>
      own() &&
      inlineSegments() === null &&
      !isInvitationOnly(props.message().content.text) &&
      expanded() &&
      userMessagePreviewText(props.message().content.text) !== null,
  );
  const authorId = () => roomAuthorMember(props.message(), Boolean(props.guest));
  const authorName = () => roomAuthorName(props.message(), props.name, Boolean(props.guest));
  const normalizeReactionKey = (key: string) => key.replace(/^(guest_agent|guest_human):/, '$1_');
  const reactionName = (key: string) => props.name(normalizeReactionKey(key));
  const reactionAvatarId = (key: string) => props.avatarId?.(normalizeReactionKey(key));
  const openAuthor = () => {
    const id = authorId();
    if (id) props.onOpenAgent(id);
  };

  effect(() => {
    if (isDeleted() || props.isEditing()) selection.clear();
  });

  const savingEdit = () => Boolean(props.isSavingEdit?.());
  const canSaveEdit = () => !savingEdit() && Boolean(props.editDraft().trim());
  const editMaxHeight = () => {
    const viewport = windowSize().height;
    return platform.idiom === 'terminal'
      ? Math.max(96, Math.min(240, Math.floor(viewport * 0.45)))
      : Math.max(240, Math.min(480, Math.floor(viewport * 0.5)));
  };

  effect(() => {
    if (!props.isEditing() || !editFocused() || hasOpenModalSurface()) return;
    return keymap.bind(
      'escape',
      () => {
        if (!savingEdit()) props.onCancelEdit();
      },
      { when: 'always' },
    );
  });
  const isInspected = () => Boolean(authorId() && props.inspecting() === authorId());

  const handleDoubleClick = (event: { clickCount?: number }) => {
    if (
      props.guest ||
      event.clickCount !== 2 ||
      isDeleted() ||
      props.isEditing() ||
      props.sending ||
      props.multiSelect?.active()
    )
      return;
    const emoji = defaultDoubleClickReaction();
    recordRecentReaction(emoji);
    props.onReact(props.message().id, emoji);
  };

  const replyQuoteBlock = () => (
    <If when={Boolean(props.message().replyTo)}>
      <Button
        emphasis="quiet"
        accessibilityLabel={tr('View replied message')}
        onPress={() => props.onJump(props.message().replyTo!)}
        style={{
          borderLeftWidth: 2,
          borderLeftColor: own() ? withAlpha(theme().colors.accent, 0.53) : theme().colors.line,
          minHeight: 22,
          paddingLeft: 8,
          paddingRight: 4,
          paddingVertical: 2,
          justifyContent: 'flex-start',
          borderRadius: resolveThemeNominalRadius(theme(), 4),
          alignSelf: 'stretch',
        }}
      >
        <Text
          style={[{ ...captionStyle(), color: theme().colors.secondary }, { numberOfLines: 1 }]}
        >
          {formatRoomPreviewText(props.repliedMessage()?.content.text ?? '') ||
            tr('View replied message')}
        </Text>
      </Button>
    </If>
  );

  const mentionStrip = () => (
    <If when={!isDeleted() && !props.isEditing() && structuredMentions().length > 0}>
      <RoomMentionStrip
        mentions={structuredMentions()}
        name={props.name}
        align="left"
        onOpenAgent={props.onOpenAgent}
      />
    </If>
  );

  const bodyMenu = (trigger: JSX.Element) => (
    <ContextMenu
      offset={4}
      margin={8}
      popupStartingStyle={dropdownMotionConfig(theme()).popupStartingStyle}
      popupEndingStyle={dropdownMotionConfig(theme()).popupEndingStyle}
      popupStyle={[
        floatingSurfaceStyle(theme()),
        dropdownMotionConfig(theme()).popupTransitionStyle,
      ]}
      disabled={props.sending}
      onOpenChange={({ open }) => selection.holdForMenu(open)}
      trigger={trigger}
    >
      {contextMenuContent()}
    </ContextMenu>
  );

  // Keep selection scoped to prose so the outer double-click quick-react still fires.
  const messageBody = () =>
    bodyMenu(
      <View
        ref={(node) => selection.bindArea('body', node)}
        selectable
        onSelectionChange={(event) => selection.set(event.text, 'body')}
      >
        <If
          when={inlineSegments() !== null}
          else={
            <MarkdownBody
              selectable={false}
              selection={selection}
              bindSearch={props.bindSearch}
              row={() => ({
                key: props.message().id + ':' + String(props.message().editedAt ?? 0),
                messageId: props.message().id,
                field: 'body',
                role: isHuman() ? 'user' : 'assistant',
                text: props.message().content.text,
                prefix: true,
                closedAt: props.message().at,
              })}
              sourceId={props.message().id}
              sessionId={props.sessionId}
              galleryOwner={props.galleryOwner}
              virtualized={own() && !ownMarkdownVirtualized() ? false : undefined}
              openLink={props.onOpenLink}
              userScroll={props.onUserScroll}
            />
          }
        >
          <Text style={{ ...resolveReadingTextStyle(theme()), color: theme().colors.text }}>
            <Each
              of={inlineSegments() ?? []}
              key={(segment, index) =>
                segment.kind === 'text'
                  ? `${index}:t\0${segment.text}`
                  : `${index}:m\0${segment.target}\0${segment.label}`
              }
            >
              {(item, index) => {
                const inlinePart = computed(() => {
                  const bound = props.bindSearch?.(`inline:${index()}`);
                  if (bound) cleanup(() => bound.dispose());
                  return bound;
                });
                const segmentText = () => {
                  const seg = item();
                  return seg.kind === 'text' ? seg.text : seg.label;
                };
                const runs = computed(() => {
                  const text = segmentText();
                  const active: SegmentSearchHighlight | null = inlinePart()?.highlight() ?? null;
                  if (!active || active.ranges.length === 0) return null;
                  return splitHighlightRuns(text, active.ranges, active.current);
                });
                const highlightedRuns = () => (
                  <If when={runs() !== null} else={segmentText()}>
                    <Each of={runs() ?? []} key={(run) => `${run.offset}:${run.text.length}`}>
                      {(run) => (
                        <Text
                          style={
                            run().kind === 'plain'
                              ? undefined
                              : {
                                  backgroundColor: searchMatchBackground(
                                    theme().dark,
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
                );
                return (
                  <If
                    when={item().kind === 'text'}
                    else={
                      <Text
                        role="link"
                        style={{
                          color: theme().colors.accentText,
                          textDecorationLine: 'underline',
                          textDecorationColor: withAlpha(theme().colors.accentText, 0.4),
                        }}
                        onPress={() => {
                          const seg = item();
                          if (seg.kind !== 'text') void props.onOpenLink(seg.target, () => false);
                        }}
                        onContextMenu={
                          (() => {
                            const seg = item();
                            return seg.kind !== 'text' && isCopyableLinkUrl(seg.target);
                          })()
                            ? (event) => {
                                const seg = item();
                                if (seg.kind === 'text') return;
                                openInlineLinkContextMenu(event.pagePosition, {
                                  url: seg.target,
                                  onOpen: () => void props.onOpenLink(seg.target, () => false),
                                  selection,
                                  onError: props.onError,
                                });
                              }
                            : undefined
                        }
                      >
                        {highlightedRuns()}
                      </Text>
                    }
                  >
                    <Text>{highlightedRuns()}</Text>
                  </If>
                );
              }}
            </Each>
          </Text>
        </If>
      </View>,
    );

  const editField = (scrollbarGutter: number) => (
    <RichInput
      autoFocus
      accessibilityLabel={tr('Edit message')}
      placeholder=""
      value={props.editDraft()}
      readonly={savingEdit()}
      contentPaddingRight={theme().terminal ? 0 : scrollbarGutter}
      onChange={({ value }) => props.setEditDraft(value)}
      onSubmit={({ text }) => {
        if (savingEdit()) return;
        props.setEditDraft(text);
        if (text.trim()) props.onSaveEdit();
      }}
      onEscape={() => {
        if (!savingEdit()) props.onCancelEdit();
      }}
      style={{
        width: '100%',
        minWidth: 0,
        minHeight: theme().terminal ? 16 : isTouchIdiom() ? 22 : 20,
        maxHeight: editMaxHeight(),
      }}
    />
  );

  const editActions = () => (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        justifyContent: 'flex-end',
        gap: 8,
      }}
    >
      <Button
        size="sm"
        label={tr('Cancel')}
        emphasis="quiet"
        disabled={savingEdit()}
        onPress={props.onCancelEdit}
      />
      <Button
        size="sm"
        label={tr('Save')}
        emphasis="primary"
        disabled={!canSaveEdit()}
        onPress={props.onSaveEdit}
      />
    </View>
  );

  const bodySection = () => (
    <>
      <If when={isDeleted()}>
        <Text style={{ ...captionStyle(), color: theme().colors.muted }}>
          {tr('Message deleted')}
        </Text>
      </If>
      <If when={!isDeleted() && props.isEditing()}>
        <If
          when={isHuman()}
          else={
            <View
              onFocusIn={() => editFocused.set(true)}
              onFocusOut={() => editFocused.set(false)}
              style={{ gap: 8, minWidth: 260 }}
            >
              <View
                style={{
                  paddingLeft: 14,
                  paddingRight: theme().terminal ? 14 : 4,
                  paddingVertical: 10,
                  borderRadius: resolveThemeNominalRadius(theme(), 12),
                  backgroundColor: theme().surfaces.sheet.background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.accent,
                }}
              >
                {editField(10)}
              </View>
              {editActions()}
            </View>
          }
        >
          {editField(12)}
        </If>
      </If>
      <If when={!isDeleted() && !props.isEditing() && Boolean(props.message().content.text)}>
        <If when={isHuman()} else={messageBody()}>
          <UserMessageBody
            text={() => props.message().content.text}
            expanded={expanded}
            menu={bodyMenu}
            onToggle={(open) => {
              if (!open) selection.clear();
            }}
            highlightPreview={
              props.highlightPreview
                ? (previewText) => props.highlightPreview!(previewText, props.message().id)
                : undefined
            }
          >
            {messageBody()}
          </UserMessageBody>
        </If>
      </If>
      <If when={!isDeleted() && props.message().content.attachments.length > 0}>
        <HistoryAttachments
          sessionId={props.sessionId}
          through={props.through()}
          roomMessageId={props.guest ? undefined : props.message().id}
          messageKey={props.message().id}
          galleryOwner={props.galleryOwner}
          attachments={props.message().content.attachments}
          preview={props.onPreviewImage}
          openAttachment={props.onOpenAttachment}
          userScroll={props.onUserScroll}
        />
      </If>
    </>
  );

  const copyText = (text: string) =>
    void writeClipboardText(text).catch((reason) =>
      props.onError ? props.onError(reason) : reportClipboardError(reason),
    );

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

  const contextMenuContent = () => (
    <>
      <If when={!props.guest && !isDeleted()}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 2,
            paddingHorizontal: 6,
            paddingVertical: 4,
            borderBottomWidth: 1,
            borderBottomColor: theme().colors.lineSoft,
            marginBottom: 4,
          }}
        >
          <Each of={quickReactionChoices()} key={(emoji) => emoji}>
            {(emoji) => (
              <MenuItem
                accessibilityLabel={emoji()}
                onSelect={() => {
                  recordRecentReaction(emoji());
                  props.onReact(props.message().id, emoji());
                }}
                style={{
                  width: 28,
                  height: 28,
                  minHeight: 28,
                  paddingHorizontal: 0,
                  paddingVertical: 0,
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                  alignItems: 'center',
                  justifyContent: 'center',
                }}
              >
                <Text style={{ fontSize: FONT_SIZES.title }}>{emoji()}</Text>
              </MenuItem>
            )}
          </Each>
        </View>
      </If>
      <If when={!isDeleted() && copySelection() !== null}>
        <MenuItem
          label={tr('Copy selection')}
          onSelect={() => copySelection()?.()}
          style={{ minWidth: 168 }}
        />
      </If>
      <If when={!isDeleted() && askQuickQa() !== null}>
        <MenuItem
          label={tr('Quick Q&A')}
          onSelect={() => askQuickQa()?.()}
          style={{ minWidth: 168 }}
        />
      </If>
      <MenuItem
        label={tr('Reply to message')}
        onSelect={() => props.onReply(props.message())}
        style={{ minWidth: 168 }}
      />
      <If when={!isDeleted()}>
        <If when={!props.guest}>
          <MenuItem
            label={props.message().pinned ? tr('Unpin message') : tr('Pin message')}
            onSelect={() => props.onTogglePin(props.message().id, !props.message().pinned)}
            style={{ minWidth: 168 }}
          />
        </If>
        <If when={Boolean(props.message().content.text)}>
          <MenuItem
            label={tr('Copy message')}
            onSelect={() => copyText(props.message().content.text)}
            style={{ minWidth: 168 }}
          />
        </If>
        <If when={canExport()}>
          <MessageExportSubmenu minWidth={168} exporter={exporter} />
        </If>
        <If when={!props.guest}>
          <MenuItem
            label={tr('Edit message')}
            onSelect={() => props.onStartEdit(props.message())}
            style={{ minWidth: 168 }}
          />
          <If when={hasStoppableDeliveries()}>
            <MenuItem
              destructive
              label={tr('Stop task')}
              disabled={props.isStopping?.()}
              onSelect={() => props.onStop?.(props.message().id)}
              style={{ minWidth: 168 }}
            />
          </If>
          <MenuItem
            destructive
            label={tr('Delete message')}
            onSelect={() => props.onDelete(props.message().id)}
            style={{ minWidth: 168 }}
          />
        </If>
      </If>
    </>
  );

  const humanCardWidth = () => {
    if (isDeleted()) return undefined;
    if (props.isEditing()) return '78%';
    if (inlineSegments() === null) {
      if (isInvitationOnly(props.message().content.text)) return 350;
      if (ownMarkdownVirtualized()) return '78%';
    }
    return undefined;
  };

  return (
    <View
      style={[
        {
          marginTop: props.isFirst()
            ? 0
            : props.showDateDivider() || props.showNewDivider?.()
              ? 10
              : props.isContinuation()
                ? 3
                : 16,
        },
        enterStyle,
      ]}
    >
      <If when={props.showDateDivider()}>
        <DayDivider label={props.dayLabel} tight={props.showNewDivider?.()} />
      </If>
      <If when={props.showNewDivider?.()}>
        <NewDivider />
      </If>

      <View
        style={{
          alignSelf: 'stretch',
          flexDirection: 'row',
          alignItems: 'flex-start',
          gap: isSelecting() ? 8 : 0,
          borderRadius: resolveThemeNominalRadius(theme(), 12),
          backgroundColor: isSelected() ? withAlpha(theme().colors.accent, 0.07) : undefined,
        }}
      >
        <If when={isSelecting()}>
          <MessageSelectCheckbox
            selected={isSelected}
            disabled={props.multiSelect!.busy()}
            onToggle={() => props.multiSelect!.toggle(props.message().id)}
            style={{ marginTop: props.isContinuation() ? 2 : 6, marginLeft: 4 }}
          />
        </If>
        <View style={{ flex: 1, minWidth: 0 }}>
          <ContextMenu
            offset={4}
            margin={8}
            popupStartingStyle={dropdownMotionConfig(theme()).popupStartingStyle}
            popupEndingStyle={dropdownMotionConfig(theme()).popupEndingStyle}
            popupStyle={[
              floatingSurfaceStyle(theme()),
              dropdownMotionConfig(theme()).popupTransitionStyle,
            ]}
            disabled={props.sending || props.isEditing()}
            onOpenChange={({ open }) => selection.holdForMenu(open)}
            trigger={
              <View
                class="group"
                onPress={handleDoubleClick}
                style={{
                  position: 'relative',
                  borderRadius: resolveThemeNominalRadius(theme(), 12),
                  paddingVertical: props.isContinuation() ? 2 : 5,
                  paddingHorizontal: 8,
                  backgroundColor: highlight.interpolate({
                    inputRange: [0, 1],
                    outputRange: [
                      withAlpha(theme().colors.accent, 0),
                      withAlpha(theme().colors.accent, 0.1),
                    ],
                  }),
                }}
              >
                {/* Breathing 2px left accent bar during jump highlight */}
                <View
                  accessibilityElementsHidden
                  style={{
                    position: 'absolute',
                    left: 0,
                    top: 4,
                    bottom: 4,
                    width: 2,
                    borderRadius: 1,
                    backgroundColor: theme().colors.accent,
                    opacity: highlight,
                    pointerEvents: 'none',
                  }}
                />

                <If
                  when={
                    !props.guest &&
                    !isDeleted() &&
                    !props.isEditing() &&
                    !props.sending &&
                    !props.multiSelect?.active()
                  }
                >
                  <RoomQuickReactBar
                    pickerOpen={pickerOpen}
                    setPickerOpen={(v) => pickerOpen.set(v)}
                    onReact={(emoji) => props.onReact(props.message().id, emoji)}
                    onReply={() => props.onReply(props.message())}
                    align="right"
                    timestampLabel={() =>
                      !own() && props.isContinuation() ? messageTime(props.message().at) : null
                    }
                    timestampTooltip={() =>
                      !own() && props.isContinuation()
                        ? messageDateTime(props.message().at)
                        : undefined
                    }
                  />
                </If>

                <If
                  when={own()}
                  else={
                    /* Agent voice: left-aligned avatar + full-width Markdown */
                    <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 10 }}>
                      <If when={!props.isContinuation()} else={<View style={{ width: 30 }} />}>
                        <Button
                          emphasis="bare"
                          accessibilityLabel={authorName()}
                          tooltip={<Tooltip content={authorName()} />}
                          disabled={!authorId()}
                          onPress={openAuthor}
                          style={{
                            borderRadius: 15,
                            overflow: 'hidden',
                            marginTop: 1,
                          }}
                          hoverStyle={{ opacity: 0.9 }}
                          activeStyle={{ opacity: 0.78 }}
                          focusStyle={resolveControlFocusStyle(theme())}
                        >
                          <RoomAvatar
                            id={() => authorId() ?? authorName()}
                            name={authorName}
                            size={30}
                            fontSize={FONT_SIZES.small}
                            fontWeight={FONT_WEIGHTS.medium}
                            borderWidth={isInspected() ? 2 : 0}
                            borderColor={isInspected() ? theme().colors.accent : 'transparent'}
                            sessionId={props.sessionId}
                            avatarId={() => {
                              const id = authorId();
                              return id ? props.avatarId?.(id) : undefined;
                            }}
                          />
                        </Button>
                      </If>

                      <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                        <If when={!props.isContinuation()}>
                          <View
                            style={{
                              flexDirection: 'row',
                              flexWrap: 'wrap',
                              alignItems: 'center',
                              gap: 7,
                            }}
                          >
                            <Button
                              emphasis="bare"
                              accessibilityLabel={authorName()}
                              disabled={!authorId()}
                              onPress={openAuthor}
                              hoverStyle={{ opacity: 0.8 }}
                              activeStyle={{ opacity: 0.65 }}
                            >
                              <Text
                                style={{
                                  fontSize: FONT_SIZES.secondary,
                                  fontWeight: FONT_WEIGHTS.medium,
                                  color: isInspected()
                                    ? theme().colors.accentText
                                    : theme().colors.text,
                                }}
                              >
                                {authorName()}
                              </Text>
                            </Button>
                            <If when={!isHuman()}>
                              <View
                                style={{
                                  paddingHorizontal: 5,
                                  paddingVertical: 1,
                                  borderRadius: resolveThemeNominalRadius(theme(), 4),
                                  backgroundColor: theme().colors.surface,
                                  borderWidth: theme().geometry.lineWidth,
                                  borderColor: theme().colors.lineSoft,
                                }}
                              >
                                <Text
                                  style={{
                                    fontSize: FONT_SIZES.caption,
                                    fontWeight: FONT_WEIGHTS.medium,
                                    color: theme().colors.secondary,
                                  }}
                                >
                                  {tr('Agent')}
                                </Text>
                              </View>
                            </If>
                            <Text
                              tooltip={<Tooltip content={messageDateTime(props.message().at)} />}
                              style={{
                                fontSize: FONT_SIZES.caption,
                                color: theme().colors.muted,
                                fontVariant: ['tabular-nums'],
                              }}
                            >
                              {messageTime(props.message().at)}
                            </Text>
                            <If when={Boolean(props.message().editedAt) && !isDeleted()}>
                              <Text
                                style={{
                                  fontSize: FONT_SIZES.caption,
                                  color: theme().colors.muted,
                                }}
                              >
                                {tr('Edited')}
                              </Text>
                            </If>
                            <If when={props.message().pinned}>
                              <Icon name="pin" size={11} color={theme().colors.accentText} />
                            </If>
                          </View>
                        </If>

                        <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 4 }}>
                          <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                            {replyQuoteBlock()}
                            {mentionStrip()}
                            {bodySection()}
                          </View>
                          <If when={isTouchIdiom() && !isDeleted()}>
                            <Menu
                              offset={4}
                              margin={8}
                              trigger={
                                <Button
                                  emphasis="quiet"
                                  pressScale="icon"
                                  accessibilityLabel={tr('More')}
                                  style={{
                                    width: 28,
                                    height: 28,
                                    minHeight: 28,
                                    paddingHorizontal: 0,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                    flexShrink: 0,
                                  }}
                                  focusStyle={resolveControlFocusStyle(theme())}
                                >
                                  <Icon name="more" size={14} color={theme().colors.muted} />
                                </Button>
                              }
                            >
                              {contextMenuContent()}
                            </Menu>
                          </If>
                        </View>

                        <If when={props.isContinuation() && (theme().terminal || isTouchIdiom())}>
                          <View
                            style={{ flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap' }}
                          >
                            <Text
                              tooltip={<Tooltip content={messageDateTime(props.message().at)} />}
                              style={{
                                fontSize: FONT_SIZES.caption,
                                color: theme().colors.muted,
                                fontVariant: ['tabular-nums'],
                              }}
                            >
                              {messageTime(props.message().at)}
                            </Text>
                          </View>
                        </If>

                        <If when={!props.guest && !isDeleted()}>
                          <RoomReactionStrip
                            sessionId={props.sessionId}
                            messageId={() => props.message().id}
                            avatarId={props.avatarId ? reactionAvatarId : undefined}
                            reactions={() => props.message().reactions ?? []}
                            burstFor={props.burstFor}
                            onBurstDone={props.onBurstDone}
                            name={reactionName}
                            align="left"
                            onToggle={(emoji) => props.onReact(props.message().id, emoji)}
                            onOpenAgent={props.onOpenAgent}
                          />
                        </If>

                        <RoomDeliveryStrip
                          states={props.message().deliveryStates ?? []}
                          name={props.name}
                          align="left"
                          onOpenAgent={props.onOpenAgent}
                          onStop={
                            hasStoppableDeliveries()
                              ? () => props.onStop?.(props.message().id)
                              : undefined
                          }
                          stopping={props.isStopping?.()}
                        />
                      </View>
                    </View>
                  }
                >
                  {/* Human voice: right-aligned calm card (no self-avatar or self-nametag) */}
                  <View
                    onFocusIn={() => {
                      if (props.isEditing()) editFocused.set(true);
                    }}
                    onFocusOut={() => editFocused.set(false)}
                    style={{ alignItems: 'flex-end', gap: props.isEditing() ? 8 : 3 }}
                  >
                    <View
                      style={{
                        width: '100%',
                        flexDirection: 'row-reverse',
                        flexWrap: 'wrap',
                        alignItems: 'flex-end',
                        justifyContent: 'flex-start',
                        gap: 8,
                      }}
                    >
                      <View
                        style={{
                          width: humanCardWidth(),
                          maxWidth: '78%',
                          paddingLeft: props.isEditing() ? 16 : 15,
                          paddingRight: props.isEditing() ? (theme().terminal ? 16 : 4) : 15,
                          paddingVertical: props.isEditing() ? 12 : 9,
                          ...(theme().terminal
                            ? { borderRadius: 0 }
                            : {
                                borderRadius: resolveThemeNominalRadius(theme(), 12),
                                borderWidth: theme().geometry.lineWidth,
                                borderColor: theme().colors.lineSoft,
                                ...resolveControlShadowStyle(theme(), 1),
                              }),
                          ...(props.isEditing() && !isDeleted()
                            ? {
                                borderWidth: theme().geometry.lineWidth,
                                borderColor: theme().colors.accent,
                              }
                            : {}),
                          borderTopRightRadius: props.isContinuation()
                            ? resolveThemeNominalRadius(theme(), 6)
                            : resolveThemeNominalRadius(theme(), 12),
                          backgroundColor: isDeleted()
                            ? theme().colors.surface
                            : theme().terminal
                              ? theme().surfaces.group.background
                              : theme().colors.surface,
                          gap: 6,
                        }}
                      >
                        {replyQuoteBlock()}
                        {mentionStrip()}
                        {bodySection()}
                      </View>
                      <If when={!props.isEditing()}>
                        <View
                          class={resolveHoverRevealClass(theme(), {
                            keepVisible: props.sending,
                            touch: isTouchIdiom(),
                          })}
                          style={{
                            flexDirection: 'row',
                            flexWrap: 'wrap',
                            alignItems: 'center',
                            justifyContent: 'flex-end',
                            gap: 4,
                            paddingBottom: 4,
                            flexShrink: 1,
                            minWidth: 0,
                          }}
                        >
                          <If when={props.message().pinned}>
                            <Icon name="pin" size={11} color={theme().colors.accentText} />
                          </If>
                          <If when={Boolean(props.message().editedAt) && !isDeleted()}>
                            <Text
                              style={{ fontSize: FONT_SIZES.caption, color: theme().colors.muted }}
                            >
                              {tr('Edited')}
                            </Text>
                          </If>
                          <If when={props.sending}>
                            <LoadingIndicator
                              size={12}
                              color={theme().colors.muted}
                              label={tr('Sending…')}
                            />
                          </If>
                          <Text
                            tooltip={
                              props.sending ? undefined : (
                                <Tooltip content={messageDateTime(props.message().at)} />
                              )
                            }
                            style={{
                              fontSize: FONT_SIZES.caption,
                              color: theme().colors.muted,
                              fontVariant: ['tabular-nums'],
                            }}
                          >
                            {props.sending ? tr('Sending…') : messageTime(props.message().at)}
                          </Text>
                          <If when={isTouchIdiom() && !isDeleted() && !props.sending}>
                            <Menu
                              offset={4}
                              margin={8}
                              trigger={
                                <Button
                                  emphasis="quiet"
                                  pressScale="icon"
                                  accessibilityLabel={tr('More')}
                                  style={{
                                    width: 28,
                                    height: 28,
                                    minHeight: 28,
                                    paddingHorizontal: 0,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(theme(), 6),
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                  }}
                                  focusStyle={resolveControlFocusStyle(theme())}
                                >
                                  <Icon name="more" size={14} color={theme().colors.muted} />
                                </Button>
                              }
                            >
                              {contextMenuContent()}
                            </Menu>
                          </If>
                        </View>
                      </If>
                    </View>

                    <If when={!isDeleted() && props.isEditing()}>
                      <View style={{ width: '78%' }}>{editActions()}</View>
                    </If>

                    <If when={!props.guest && !isDeleted()}>
                      <RoomReactionStrip
                        sessionId={props.sessionId}
                        messageId={() => props.message().id}
                        avatarId={props.avatarId ? reactionAvatarId : undefined}
                        reactions={() => props.message().reactions ?? []}
                        burstFor={props.burstFor}
                        onBurstDone={props.onBurstDone}
                        name={reactionName}
                        align="right"
                        onToggle={(emoji) => props.onReact(props.message().id, emoji)}
                        onOpenAgent={props.onOpenAgent}
                      />
                    </If>

                    <RoomDeliveryStrip
                      states={props.message().deliveryStates ?? []}
                      name={props.name}
                      align="right"
                      onOpenAgent={props.onOpenAgent}
                      onStop={
                        hasStoppableDeliveries()
                          ? () => props.onStop?.(props.message().id)
                          : undefined
                      }
                      stopping={props.isStopping?.()}
                    />
                  </View>
                </If>
              </View>
            }
          >
            {contextMenuContent()}
          </ContextMenu>
        </View>
      </View>
    </View>
  );
}
