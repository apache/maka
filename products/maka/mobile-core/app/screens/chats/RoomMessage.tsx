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

import { cleanup, computed, effect, Image, Scroll, signal, Text, token, View } from 'nsh';
import { ContextMenu, MenuButton, type MenuButtonItem } from 'nsh/base';
import { ChatMarkdown } from '../../CodeBlockModal';
import {
  formatGuestAgentName,
  resolveGuestAgentOwner,
  roomAvatarColor,
  roomAvatarInitial,
  isOwnRoomMessage,
  roomAuthorMember,
  guestMember,
  isHumanRoomMember,
  roomSeatId,
  roomOwnerLabel,
  visibleRoomMessageMentions,
} from '../../../../workbench/app/roomMessage';
import type { AgentRoomMessage } from '../../bridge';
import { tr } from '../../locale';
import { cachedRoomAvatarUrl, loadRoomAvatarUrl } from '../../state/roomAvatar';
import { createTextCopy } from '../../copyText';
import { sendTransition } from './sendMotion';
import {
  roomDeliveryNotices,
  roomReply,
  roomStoppableDeliveries,
  roomStoppingDeliveries,
  roomText,
  type RoomReply,
} from '../../state/roomDraft';
import type { RoomMember, RoomAction } from '../../state/sessions';
import { spacing, type } from '../../theme/tokens';
import { Button, Icon } from '../../ui';
import { HistoryAttachments, type OnAttachmentPreview } from './AttachmentStrip';
import type { MessageDetailsAction } from './ChatQuotes';
import { messageActions } from './messageActions';
import { UserMessageBody, UserText } from './UserMessageBody';

const oneLine = { numberOfLines: 1, textOverflow: 'ellipsis' as const, minWidth: 0, flexShrink: 1 };
const target = {
  minHeight: spacing.rowMinHeight,
  minWidth: spacing.rowMinHeight,
  justifyContent: 'center' as const,
  alignItems: 'center' as const,
};
const quickReactions = ['👍', '❤️', '🎉', '👀', '🙏'];

export function memberName(
  member: RoomMember,
  membersById?: ReadonlyMap<string, Pick<RoomMember, 'title'>>,
  options?: { includeGuestFallback?: boolean },
) {
  const guest = guestMember(member.sessionId);
  if (guest?.[1] === 'guest_agent') {
    const owner = resolveGuestAgentOwner(guest[2]!, member, membersById);
    return (
      formatGuestAgentName(
        member.title,
        owner,
        options?.includeGuestFallback ? tr('Guest agent') : undefined,
      ) || tr('Unknown')
    );
  }
  return [member.title, member.rootName].filter(Boolean).join(' · ') || tr('Unknown');
}

export function guestLabel(id: string) {
  const guest = guestMember(id);
  if (guest) return guest[1] === 'guest_agent' ? tr('Guest agent') : tr('Guest');
}

export function RoomAvatar(props: {
  id: string;
  name: string;
  rootId?: string;
  sessionId?: string;
  avatarId?: string | null;
  size?: number;
  scope?: string;
  generation?: () => number | undefined;
}) {
  const size = props.size ?? 28;
  const url = signal<string | null>(
    cachedRoomAvatarUrl(props.rootId, props.sessionId, props.avatarId, props.scope),
  );
  const loaded = signal(false);
  const failed = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const setUrl = (next: string | null) => {
    if (url() !== next) {
      loaded.set(false);
      url.set(next);
    }
  };
  effect(() => {
    const rootId = props.rootId;
    const sessionId = props.sessionId;
    const avatarId = props.avatarId;
    const scope = props.scope;
    const generation = props.generation?.();
    failed.set(false);
    if (!rootId || !sessionId || !avatarId) {
      setUrl(null);
      return;
    }
    const cached = cachedRoomAvatarUrl(rootId, sessionId, avatarId, scope);
    if (cached) {
      setUrl(cached);
      return;
    }
    setUrl(null);
    if (props.generation && generation === undefined) return;
    void loadRoomAvatarUrl(rootId, sessionId, avatarId, { scope, generation }).then((resolved) => {
      if (
        !alive ||
        props.avatarId !== avatarId ||
        props.scope !== scope ||
        (props.generation && props.generation() !== generation)
      )
        return;
      if (resolved) setUrl(resolved);
      else failed.set(true);
    });
  });

  return (
    <View
      accessibilityElementsHidden
      style={{
        width: size,
        height: size,
        borderRadius: spacing.pillRadius,
        overflow: 'hidden',
        alignItems: 'center',
        justifyContent: 'center',
        backgroundColor: roomAvatarColor(props.id),
      }}
    >
      <If when={!(loaded() && !failed())}>
        <Text style={{ ...type.subheadlineMedium, color: token('primary-foreground') }}>
          {roomAvatarInitial(props.name)}
        </Text>
      </If>
      <If when={Boolean(url() && !failed())}>
        <Image
          src={url()!}
          onLoad={() => {
            if (alive) loaded.set(true);
          }}
          onError={() => {
            if (alive) {
              loaded.set(false);
              failed.set(true);
            }
          }}
          style={{
            position: 'absolute',
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            borderRadius: spacing.pillRadius,
            objectFit: 'cover',
          }}
        />
      </If>
    </View>
  );
}

export function RoomReplyBar(props: {
  reply: RoomReply;
  name: string;
  onJump: (id: string) => void;
  onCancel?: () => void;
}) {
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        backgroundColor: token('inline-card'),
        borderRadius: spacing.controlRadius,
        marginBottom: 4,
      }}
    >
      <Button
        onPress={() => props.onJump(props.reply.id)}
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: spacing.rowMinHeight,
          justifyContent: 'center',
          paddingHorizontal: 12,
          paddingVertical: 4,
        }}
      >
        <Text style={{ ...type.caption, ...oneLine, color: token('glass-accent') }}>
          {props.name}
        </Text>
        <Text style={{ ...type.footnote, ...oneLine, color: token('glass-foreground') }}>
          {props.reply.preview || tr('Original message')}
        </Text>
      </Button>
      <If when={props.onCancel}>
        <Button
          accessibilityLabel={tr('Cancel reply')}
          onPress={() => props.onCancel?.()}
          style={target}
        >
          <Icon name="close" color={token('glass-muted')} size={16} />
        </Button>
      </If>
    </View>
  );
}

export function RoomMentions(props: {
  rootId?: string;
  sessionId?: string;
  members: RoomMember[];
  allMembers?: ReadonlyMap<string, Pick<RoomMember, 'title'>>;
  onPick: (member: RoomMember) => void;
  compact: boolean;
}) {
  const labelFor = (member: RoomMember) =>
    memberName(member, props.allMembers, { includeGuestFallback: true });
  return (
    <Scroll
      keyboardShouldPersistTaps="handled"
      style={{
        maxHeight: props.compact ? 56 : 144,
        backgroundColor: token('surface-elevated'),
        borderRadius: spacing.groupRadius,
        marginBottom: 4,
        borderColor: token('separator'),
        borderWidth: spacing.hairline,
      }}
    >
      <Each of={props.members} key={roomSeatId}>
        {(member) => (
          <Button
            accessibilityLabel={[labelFor(member()), member().roleName].filter(Boolean).join(' · ')}
            onPress={() => props.onPick(member())}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              minHeight: 48,
              gap: 8,
              paddingHorizontal: 12,
            }}
          >
            <RoomAvatar
              id={roomSeatId(member())}
              name={labelFor(member())}
              rootId={props.rootId}
              sessionId={props.sessionId}
              avatarId={member().avatarId}
            />
            <Text style={{ ...type.bodyMedium, ...oneLine, color: token('foreground') }}>
              {labelFor(member())}
            </Text>
            <If when={member().roleName}>
              <Text style={{ ...type.footnote, ...oneLine, color: token('glass-muted') }}>
                {member().roleName}
              </Text>
            </If>
          </Button>
        )}
      </Each>
    </Scroll>
  );
}

export function PinnedBanner(props: { pins: AgentRoomMessage[]; onJump: (id: string) => void }) {
  const collapsed = signal(false);
  const pin = () => props.pins[0];
  return (
    <View
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        backgroundColor: token('inline-card'),
        borderRadius: spacing.controlRadius,
      }}
    >
      <Button
        style={target}
        accessibilityLabel={collapsed() ? tr('Show more') : tr('Show less')}
        accessibilityState={{ expanded: !collapsed() }}
        onPress={() => collapsed.update((v) => !v)}
      >
        <Icon
          name={collapsed() ? 'chevronRight' : 'chevronDown'}
          size={16}
          color={token('glass-muted')}
        />
      </Button>
      <Button
        style={{
          flex: 1,
          minWidth: 0,
          minHeight: 44,
          paddingVertical: 6,
          justifyContent: 'center',
        }}
        onPress={() => props.onJump(pin().id)}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
          <Icon name="pin" size={14} color={token('glass-accent')} />
          <Text style={{ ...type.subheadlineMedium, ...oneLine, color: token('glass-accent') }}>
            {tr('Pinned messages') + ' · ' + props.pins.length}
          </Text>
        </View>
        <If when={collapsed() ? undefined : pin()}>
          {(current) => (
            <Text style={{ ...type.footnote, ...oneLine, color: token('foreground') }}>
              {roomReply(current()).preview || tr('Original message')}
            </Text>
          )}
        </If>
      </Button>
    </View>
  );
}

export function RoomTranscriptItem(
  props: (
    | {
        membershipId: string;
        hostName?: string;
        details?: never;
        change?: never;
        onPreview?: never;
      }
    | {
        membershipId?: never;
        hostName?: never;
        details: MessageDetailsAction;
        change: (action: RoomAction) => void;
        onPreview: OnAttachmentPreview;
      }
  ) & {
    rootId?: string;
    sessionId?: string;
    ownerAvatarId?: string | null;
    avatarScope?: string;
    avatarGeneration?: () => number | undefined;
    motionKey?: string;
    onShareFile?: (path: string) => void;
    onLink: (url: string) => void;
    message: AgentRoomMessage;
    members: ReadonlyMap<string, RoomMember>;
    pinned: boolean;
    disabled: boolean;
    reply?: RoomReply;
    replyName: (reply: RoomReply) => string;
    onJump: (id: string) => void;
    onReply: (message: AgentRoomMessage) => void;
    expanded: boolean;
    onToggle(): void;
  },
) {
  const sender = () => {
    if (isOwnRoomMessage(props.message, props.membershipId)) return null;
    if (props.message.author.kind === 'scheduled') return 'scheduled';
    return roomAuthorMember(props.message, !!props.membershipId) ?? 'human';
  };
  const recipient = (id: string) => {
    const member = props.members.get(id);
    return member ? memberName(member, props.members) : tr('Unknown');
  };
  const senderSeat = () => {
    const id = sender()!;
    const member = props.members.get(id);
    return member ? roomSeatId(member) : id;
  };
  const name = () => {
    const id = sender();
    if (!id) return tr('You');
    const author = props.message.author;
    if (author.kind === 'scheduled') return tr('Scheduled');
    if (author.kind === 'guest_human') return author.displayName;
    if (author.kind === 'guest_agent') {
      const owner = resolveGuestAgentOwner(
        author.membershipId,
        { ownerName: author.ownerName },
        props.members,
      );
      return formatGuestAgentName(author.displayName, owner) || tr('Guest agent');
    }
    return id === 'human'
      ? roomOwnerLabel(props.members.get('human')?.title, props.hostName || tr('Room owner'))
      : recipient(id);
  };
  const notices = computed(() => roomDeliveryNotices(props.message.deliveryStates));
  const structuredMentions = computed(() =>
    props.message.deletedAt != null
      ? []
      : visibleRoomMessageMentions({
          text: props.message.content.text,
          mentions: props.message.mentions,
        }),
  );
  const stoppable = computed(() =>
    !props.membershipId && props.change && props.message.deletedAt == null
      ? roomStoppableDeliveries(props.message.deliveryStates)
      : [],
  );
  const stopping = computed(() =>
    !props.membershipId && props.change && props.message.deletedAt == null
      ? roomStoppingDeliveries(props.message.deliveryStates)
      : [],
  );
  const targetNames = (list: readonly { sessionId: string }[]) =>
    [...new Set(list.map((s) => recipient(s.sessionId)))].join(', ');
  const stopTargets = computed(() => targetNames(stoppable()));
  const stoppingTargets = computed(() => targetNames(stopping()));
  const noticeLabel = (notice: ReturnType<typeof roomDeliveryNotices>[number]) => {
    const name = recipient(notice.sessionId);
    if (notice.kind === 'rejected')
      return tr('Posted to Room. Not delivered to {name}: {reason}', {
        name,
        reason: tr(notice.reason),
      });
    if (notice.kind === 'stopped') return name + ' · ' + tr('Stopped');
    return (
      name + ' · ' + (notice.kind === 'waiting' ? tr('Delivery waiting') : tr('Delivery failed'))
    );
  };
  const mine = (emoji: string) =>
    !!props.message.reactions?.some(
      (r) =>
        r.emoji === emoji &&
        r.actors.some((a) =>
          props.membershipId
            ? a.kind === 'guest_human' && a.membershipId === props.membershipId
            : a.kind === 'human',
        ),
    );
  const react = (emoji: string) =>
    props.change?.({ kind: 'react', messageId: props.message.id, emoji, add: !mine(emoji) });
  const menu = computed((): MenuButtonItem[] => [
    { id: 'reply', label: tr('Reply'), icon: 'arrowshape.turn.up.left', disabled: props.disabled },
    { id: 'copy', label: tr('Copy'), icon: 'doc.on.doc', disabled: !props.message.content.text },
    ...(stoppable().length > 0
      ? [
          {
            id: 'stop',
            label: tr('Stop task'),
            icon: 'stop.fill',
            destructive: true,
            disabled: props.disabled,
          },
        ]
      : []),
    ...(props.change
      ? [
          {
            id: 'pin',
            label: props.pinned ? tr('Unpin') : tr('Pin'),
            icon: props.pinned ? 'pin.slash' : 'pin',
            disabled: props.disabled,
          },
          { id: 'details', label: props.details.label, icon: 'info.circle' },
          ...quickReactions.map((emoji) => ({
            id: emoji,
            label: emoji,
            checked: mine(emoji),
            disabled: props.disabled,
          })),
        ]
      : []),
  ]);
  const copy = createTextCopy();
  const select = ({ id }: { id: string }) => {
    if (id === 'details') return props.details?.onSelect();
    if (id === 'copy') {
      void copy(props.message.content.text, tr('Copied'));
      return;
    }
    if (props.disabled || props.message.deletedAt != null) return;
    if (id === 'reply') props.onReply(props.message);
    else if (id === 'pin')
      props.change?.({ kind: props.pinned ? 'unpin' : 'pin', messageId: props.message.id });
    else if (id === 'stop') props.change?.({ kind: 'stop_message', messageId: props.message.id });
    else react(id);
  };
  const humanText = computed(() => (!sender() ? roomText(props.message.content.text) : ''));
  const voiceOver = messageActions(
    () =>
      menu().map((item) =>
        item.checked ? { ...item, label: tr('Remove {name}', { name: item.label }) } : item,
      ),
    select,
  );
  return (
    <View style={{ alignItems: sender() ? 'flex-start' : 'flex-end' }}>
      <If
        when={props.message.deletedAt == null}
        else={
          <Text style={{ ...type.footnote, color: token('glass-muted') }}>
            {tr('Message deleted')}
          </Text>
        }
      >
        <View
          style={{
            flexDirection: sender() ? 'column' : 'row',
            alignItems: sender() ? 'flex-start' : 'center',
            width: '100%',
            justifyContent: sender() ? 'flex-start' : 'flex-end',
            gap: 4,
          }}
        >
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              maxWidth: '100%',
              flexShrink: 0,
            }}
          >
            <If when={sender()}>
              <RoomAvatar
                id={senderSeat()}
                name={name()}
                rootId={props.rootId}
                sessionId={props.sessionId}
                scope={props.avatarScope}
                generation={props.avatarGeneration}
                avatarId={
                  sender() === 'human'
                    ? (props.ownerAvatarId ?? props.members.get('human')?.avatarId)
                    : props.members.get(sender()!)?.avatarId
                }
              />
              <View
                accessible
                accessibilityLabel={name()}
                accessibilityActions={voiceOver.actions()}
                onAccessibilityAction={voiceOver.perform}
                style={{ minWidth: 0, flexShrink: 1 }}
              >
                <Text style={{ ...type.bodyMedium, ...oneLine, color: token('foreground') }}>
                  {name()}
                </Text>
              </View>
              <View
                style={{
                  backgroundColor: token('inline-card'),
                  paddingHorizontal: 8,
                  paddingVertical: 2,
                  borderRadius: spacing.controlRadius,
                  maxWidth: '40%',
                }}
              >
                <Text style={{ ...type.caption, ...oneLine, color: token('glass-muted') }}>
                  {guestLabel(sender()!) ??
                    (sender() === 'human'
                      ? tr('Host')
                      : (props.members.get(sender()!)?.roleName ?? tr('Agent')))}
                </Text>
              </View>
            </If>
            <If when={props.pinned}>
              <Icon name="pin" size={16} color={token('glass-accent')} />
            </If>
            <MenuButton
              accessibilityLabel={tr('More') + ' · ' + name()}
              items={menu()}
              onSelect={select}
            >
              <View style={target}>
                <Icon name="more" size={18} color={token('glass-muted')} />
              </View>
            </MenuButton>
          </View>
          <View style={sender() ? { width: '100%' } : { flexShrink: 1, maxWidth: '84%' }}>
            <If when={props.reply}>
              {(reply) => (
                <RoomReplyBar
                  reply={reply()}
                  name={props.replyName(reply())}
                  onJump={props.onJump}
                />
              )}
            </If>
            <If when={structuredMentions().length > 0}>
              <View
                style={{
                  flexDirection: 'row',
                  flexWrap: 'wrap',
                  justifyContent: sender() ? 'flex-start' : 'flex-end',
                  gap: 4,
                  marginBottom: 4,
                }}
              >
                <Each of={structuredMentions()} key={(id) => id}>
                  {(mention) => {
                    const label = () => '@' + recipient(mention());
                    const human = () => isHumanRoomMember({ sessionId: mention() });
                    const nonJumpable = () =>
                      Boolean(props.membershipId) || human() || mention().startsWith('guest_');
                    const pillStyle = {
                      maxWidth: '100%' as const,
                      borderRadius: spacing.pillRadius,
                      backgroundColor: token('inline-card'),
                      paddingHorizontal: 8,
                      paddingVertical: 2,
                    };
                    const pillText = () => (
                      <Text
                        style={{
                          ...type.footnote,
                          ...oneLine,
                          color: token(human() ? 'glass-muted' : 'glass-accent'),
                        }}
                      >
                        {label()}
                      </Text>
                    );
                    return (
                      <If when={!nonJumpable()} else={<View style={pillStyle}>{pillText()}</View>}>
                        <Button
                          accessibilityLabel={label()}
                          onPress={() =>
                            props.onLink(
                              mention().startsWith('maka://')
                                ? mention()
                                : 'maka://session/' + mention(),
                            )
                          }
                          style={pillStyle}
                        >
                          {pillText()}
                        </Button>
                      </If>
                    );
                  }}
                </Each>
              </View>
            </If>
            <ContextMenu
              items={menu()}
              onSelect={select}
              trigger={
                <View
                  sharedBounds={sender() ? undefined : props.motionKey}
                  sharedTransition={sendTransition}
                  style={
                    sender()
                      ? { width: '100%' }
                      : {
                          paddingHorizontal: 14,
                          paddingVertical: 10,
                          borderRadius: 18,
                          borderCurve: 'continuous',
                          backgroundColor: token('user-bubble-tint'),
                        }
                  }
                >
                  <If when={props.message.content.text}>
                    <If
                      when={!sender()}
                      else={
                        <ChatMarkdown
                          copyOwner={props.message.id}
                          selectable
                          markdown={props.message.content.text}
                          styles={{ paragraph: { ...type.body, color: token('foreground') } }}
                          onShareFile={props.onShareFile}
                          onLinkPress={({ url }) => props.onLink(url)}
                        />
                      }
                    >
                      <UserMessageBody
                        text={humanText}
                        expanded={props.expanded}
                        onToggle={props.onToggle}
                      >
                        <UserText
                          text={props.message.content.text}
                          plain={humanText()}
                          onLink={props.onLink}
                        />
                      </UserMessageBody>
                    </If>
                  </If>
                  <HistoryAttachments
                    items={props.message.content.attachments}
                    source={(_, attachmentIndex) => ({
                      kind: 'room',
                      messageId: props.message.id,
                      attachmentIndex,
                    })}
                    onPreview={props.onPreview}
                  />
                </View>
              }
            />
          </View>
        </View>
        <If when={stoppable().length > 0 || stopping().length > 0}>
          <View
            style={{
              flexDirection: 'row',
              flexWrap: 'wrap',
              justifyContent: sender() ? 'flex-start' : 'flex-end',
              alignItems: 'center',
              gap: 4,
              marginTop: 4,
              maxWidth: sender() ? '100%' : '84%',
            }}
          >
            <If when={stoppable().length > 0}>
              <Button
                disabled={props.disabled}
                accessibilityLabel={
                  stopTargets() ? tr('Stop task') + ' · ' + stopTargets() : tr('Stop task')
                }
                onPress={() =>
                  props.change?.({ kind: 'stop_message', messageId: props.message.id })
                }
                style={{
                  minHeight: spacing.rowMinHeight,
                  maxWidth: '100%',
                  paddingHorizontal: 12,
                  paddingVertical: 6,
                  borderRadius: spacing.pillRadius,
                  backgroundColor: token('destructive-tint'),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                }}
              >
                <Icon name="stop" size={12} color={token('glass-destructive')} />
                <Text
                  style={{ ...type.subheadline, ...oneLine, color: token('glass-destructive') }}
                >
                  {stopTargets() ? tr('Stop') + ' · ' + stopTargets() : tr('Stop')}
                </Text>
              </Button>
            </If>
            <If when={stopping().length > 0}>
              <View
                style={{
                  minHeight: spacing.rowMinHeight,
                  maxWidth: '100%',
                  paddingHorizontal: 12,
                  borderRadius: spacing.pillRadius,
                  backgroundColor: token('inline-card'),
                  flexDirection: 'row',
                  alignItems: 'center',
                }}
              >
                <Text style={{ ...type.subheadline, ...oneLine, color: token('glass-muted') }}>
                  {(stoppingTargets() ? stoppingTargets() + ' · ' : '') + tr('Stopping…')}
                </Text>
              </View>
            </If>
          </View>
        </If>
        <Each of={notices()} key={(notice) => notice.sessionId}>
          {(notice) => (
            <Text
              style={{
                ...type.footnote,
                maxWidth: sender() ? '100%' : '84%',
                marginTop: 4,
                color: token(
                  notice().kind === 'waiting'
                    ? 'warning-ink'
                    : notice().kind === 'stopped'
                      ? 'glass-muted'
                      : 'glass-destructive',
                ),
              }}
            >
              {noticeLabel(notice())}
            </Text>
          )}
        </Each>
        <If when={props.message.reactions?.length}>
          <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 4 }}>
            <Each of={props.message.reactions ?? []} key={(r) => r.emoji}>
              {(reaction) => (
                <Button
                  disabled={props.disabled || !props.change}
                  accessibilityState={{ selected: mine(reaction().emoji) }}
                  onPress={() => react(reaction().emoji)}
                  style={target}
                >
                  <View
                    style={{
                      borderRadius: spacing.pillRadius,
                      paddingHorizontal: 10,
                      paddingVertical: 4,
                      backgroundColor: token(
                        mine(reaction().emoji) ? 'glass-action-bg' : 'inline-card',
                      ),
                    }}
                  >
                    <Text style={{ ...type.subheadlineMedium, color: token('foreground') }}>
                      {reaction().emoji +
                        ' ' +
                        reaction().actors.length +
                        (mine(reaction().emoji) ? ' ✓' : '')}
                    </Text>
                  </View>
                </Button>
              )}
            </Each>
          </View>
        </If>
      </If>
    </View>
  );
}
