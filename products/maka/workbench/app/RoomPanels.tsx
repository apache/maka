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
  effect,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import { Menu, Popover, Tabs } from 'nsh/base';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type {
  AgentCreated,
  AgentRoomDeliveryState,
  AgentRoomMember,
  AgentRoomMessage,
  AgentScheduledSummary,
  AgentSession,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { RoomDirectory } from '../../../../packages/plugin-sdk/src/workbench-views.js';
import type { UiHost } from '../../../../packages/plugin-sdk/src/workbench.js';
import { createHost, type Host, type Output } from './host';
import { Icon } from './Icon';
import { RoomHomeLabel, roomRoleAccess } from './RoomAgentLabels';
import { RoomInvites } from './RoomInvites';
import { RoomScheduledPanel } from './RoomSchedules';
import { changeRoomMember, type RoomMemberChange } from './roomMembership';
import { scopeRoot } from './rootClient';
import { toast } from './toastStore';
import { RoomPlanChecks } from './RoomPlanChecks';
import { messageTime } from './localDayClock';
import {
  pickRoomAvatarBase64,
  RoomAvatar,
  RoomSeats,
  roomAvatarTargetForMember,
  type RoomAvatarTarget,
} from './RoomAvatar';
import { delayed } from './delayed';
import { AgentLoader, LOADING_DELAY_MS, LoadingIndicator, ShimmerText } from './Loading';
import { InteractionAction } from './InteractionComposer';
import { DialogClose, DialogHeader, ModalDialog } from './ModalDialog';
import { tr } from './locale';
import {
  beginRoomSearch,
  formatGuestAgentName,
  formatRoomLatency,
  formatRoomPreviewText,
  type RoomLink,
  type RoomSearchState,
  resolveRoomSearchSuccess,
  roomDeliveryReasonKey,
  guestMember,
  isHumanRoomMember,
  roomAuthorMember,
  roomMemberId,
  roomRootLabel,
  roomSeatId,
  roomSessionId,
  roomResult,
  roomStoppableDeliveries,
  roomStoppingDeliveries,
} from './roomMessage';
import { useBreathingStyle } from './roomMotion';
import {
  Button,
  bodyTextStyle,
  dropdownMotionProps,
  C,
  captionTextStyle,
  controlStyle,
  filledButtonAccentColor,
  floatingStyle,
  inputBorderRadius,
  inputTextStyle,
  layered,
  lineWidth,
  motion,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  quietHoverStyle,
  radius,
  SearchClearButton,
  stateLayer,
  textTooltip,
  fontSizes,
  fontWeights,
  sectionHeaderTextStyle,
  ViewSegment,
} from './ui';

import { rememberUsedRole, type RoleSummary } from './roleSettingsState';
import { visibleRoomRoles } from './roleSettingsCore';

function lastCheckText(member: AgentRoomMember): string | null {
  return member.plan ? tr('Last check {time}', { time: messageTime(member.plan.checkedAt) }) : null;
}

function roleUnavailableReason(role: RoleSummary): string | null {
  switch (role.availability.kind) {
    case 'backendUnavailable':
      return tr('Model or runtime unavailable');
    case 'thinkingLevelUnavailable':
      return tr('Reasoning effort unavailable');
    case 'invalidFile':
      return role.availability.message;
    default:
      return null;
  }
}
type SearchMatch = Output<'agent', 'roomSearch'>['items'][number];

/** Only mounted while a member is actively working, keeping idle rooms at 0fps. */
function BreathingMemberRing() {
  const pulse = useBreathingStyle(false);
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          position: 'absolute',
          top: -2,
          left: -2,
          right: -2,
          bottom: -2,
          borderRadius: 13,
          borderWidth: 1.5,
          borderColor: C.accent,
          pointerEvents: 'none',
        },
        pulse,
      ]}
    />
  );
}

/** Only mounted while a member is waiting on human approval, keeping idle rooms at 0fps. */
function BreathingWaitingDot() {
  const pulse = useBreathingStyle(true);
  return (
    <View
      accessibilityElementsHidden
      style={[
        {
          position: 'absolute',
          right: -1,
          bottom: -1,
          width: 8,
          height: 8,
          borderRadius: 4,
          backgroundColor: C.warning,
          borderWidth: 1.5,
          borderColor: C.background,
          pointerEvents: 'none',
        },
        pulse,
      ]}
    />
  );
}

/** Single-line header controls: overlapping member avatars, overlay Pins & Search popovers, and actions menu. */
function roomLinkTone(link: RoomLink) {
  if (link.rttMs <= 100) return C.success;
  if (link.rttMs <= 250) return C.warning;
  return C.danger;
}

function roomLinkLabel(link: RoomLink) {
  const path = link.kind === 'direct' ? tr('Direct') : tr('Relay');
  return `${path} · ${formatRoomLatency(link.rttMs)}`;
}

export function RoomHeaderControls(props: {
  guest?: boolean;
  hostName?: string;
  link?: () => RoomLink | null;
  reconnecting?: () => boolean;
  inspectorOpen?: () => boolean;
  connectionOpen?: () => boolean;
  onToggleInspector?: () => void;
  onOpenConnection?: () => void;
  sessionId: string;
  host: Host;
  members(): readonly AgentRoomMember[];
  pinned(): readonly AgentRoomMessage[];
  inspecting(): string | null;
  name(id: string): string;
  spaceLabel?: () => string;
  spacePluginActive?: () => boolean;
  returnToSpaceLabel?: () => string | null;
  onReturnToSpace?: () => void;
  onOpenSpaces?: () => void;
  onOpenAgent(id: string): void;
  onOpenMembers(): void;
  onJump(messageId: string, query?: string): void;
  onUnpin(messageId: string): void;
  menuItems?: JSX.Element;
}) {
  const pinnedOpen = signal(false);
  const searchOpen = signal(false);
  const seat = RoomSeats();
  const avatarGroupHovered = signal(false);
  const hoveredAvatarIndex = signal<number | null>(null);
  const activeMembers = () => props.members().filter((m) => !m.unavailable && !m.archived);
  const shownMembers = () => activeMembers().slice(0, 5);
  const narrow = () => platform.idiom !== 'terminal' && windowSize().width < 520;
  const touch = platform.idiom === 'phone' || platform.idiom === 'pad';
  const headerBtnSize = () => (touch || narrow() ? 34 : 28);
  const overflowCount = () => Math.max(0, activeMembers().length - 5);

  const guestLink = () => (props.guest ? (props.link?.() ?? null) : null);
  const connectionOpen = () => Boolean(props.connectionOpen?.());

  return (
    <View style={{ flexDirection: 'row', alignItems: 'center', gap: 4 }}>
      <If when={Boolean(props.onReturnToSpace && props.returnToSpaceLabel?.())}>
        <Button
          testID="room-header-return-space"
          accessibilityLabel={tr('Return to {space}', {
            space: props.returnToSpaceLabel?.() ?? '',
          })}
          tooltip={textTooltip(() =>
            tr('Return to {space}', { space: props.returnToSpaceLabel?.() ?? '' }),
          )}
          onPress={() => props.onReturnToSpace?.()}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: 26,
            paddingHorizontal: 8,
            marginRight: 4,
            borderRadius: radius(6),
            backgroundColor: stateLayer('selected'),
            borderWidth: lineWidth(),
            borderColor: C.accent,
          }}
          surface="filled"
          fill={stateLayer('selected')}
          focusStyle={quietFocusStyle()}
        >
          <Icon name="mosaic" size={12} color={C.accentText} />
          <Text
            style={{
              ...captionTextStyle,
              color: C.accentText,
              fontWeight: fontWeights.medium,
            }}
          >
            {tr('Return to {space}', { space: props.returnToSpaceLabel?.() ?? '' })}
          </Text>
        </Button>
      </If>
      <If when={Boolean(props.onOpenSpaces && props.spaceLabel)}>
        <Button
          testID="room-header-space-picker"
          accessibilityLabel={tr('Room spaces')}
          tooltip={textTooltip(() => tr('Room spaces'))}
          onPress={() => props.onOpenSpaces?.()}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: 26,
            paddingHorizontal: 8,
            marginRight: 4,
            borderRadius: radius(6),
            backgroundColor: props.spacePluginActive?.() ? stateLayer('selected') : C.surface,
            borderWidth: lineWidth(),
            borderColor: props.spacePluginActive?.() ? C.accent : C.lineSoft,
          }}
          surface="filled"
          fill={props.spacePluginActive?.() ? stateLayer('selected') : C.surface}
          focusStyle={quietFocusStyle()}
        >
          <Icon
            name={props.spacePluginActive?.() ? 'mosaic' : 'conversation'}
            size={12}
            color={props.spacePluginActive?.() ? C.accentText : C.secondary}
          />
          <Text
            style={{
              ...captionTextStyle,
              color: props.spacePluginActive?.() ? C.accentText : C.text,
              fontWeight: props.spacePluginActive?.() ? fontWeights.medium : fontWeights.regular,
            }}
          >
            {props.spaceLabel?.() ?? tr('Chat')}
          </Text>
        </Button>
      </If>
      <If when={guestLink()}>
        {(link) => (
          <Button
            accessibilityLabel={
              props.hostName
                ? `${props.hostName} · ${roomLinkLabel(link())}`
                : roomLinkLabel(link())
            }
            tooltip={textTooltip(() =>
              props.hostName
                ? `${props.hostName} · ${roomLinkLabel(link())}`
                : roomLinkLabel(link()),
            )}
            selected={connectionOpen()}
            onPress={props.onOpenConnection ?? props.onToggleInspector ?? props.onOpenMembers}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 6,
              height: 26,
              paddingHorizontal: 7,
              marginRight: 2,
              borderRadius: radius(6),
              backgroundColor: connectionOpen() ? stateLayer('selected') : 'transparent',
            }}
            hoverStyle={
              connectionOpen() ? { backgroundColor: stateLayer('selected') } : quietHoverStyle()
            }
            activeStyle={quietActiveStyle()}
            focusStyle={quietFocusStyle()}
          >
            <View
              accessibilityElementsHidden
              style={{
                width: 6,
                height: 6,
                borderRadius: 3,
                backgroundColor: roomLinkTone(link()),
              }}
            />
            <Text style={{ ...captionTextStyle, color: connectionOpen() ? C.text : C.muted }}>
              {narrow() ? formatRoomLatency(link().rttMs) : roomLinkLabel(link())}
            </Text>
          </Button>
        )}
      </If>
      <If when={Boolean(props.guest && !guestLink() && props.reconnecting?.())}>
        <Button
          accessibilityLabel={tr('Reconnecting…')}
          tooltip={textTooltip(() => props.hostName ?? tr('Reconnecting…'))}
          selected={connectionOpen()}
          onPress={props.onOpenConnection ?? props.onToggleInspector ?? props.onOpenMembers}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            height: 26,
            paddingHorizontal: 7,
            marginRight: 2,
            borderRadius: radius(6),
            backgroundColor: connectionOpen() ? stateLayer('selected') : 'transparent',
          }}
          hoverStyle={
            connectionOpen() ? { backgroundColor: stateLayer('selected') } : quietHoverStyle()
          }
          activeStyle={quietActiveStyle()}
          focusStyle={quietFocusStyle()}
        >
          <View
            accessibilityElementsHidden
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              backgroundColor: C.warning,
            }}
          />
          <Text style={{ ...captionTextStyle, color: connectionOpen() ? C.text : C.secondary }}>
            {tr('Reconnecting…')}
          </Text>
        </Button>
      </If>
      {/* On narrow screens collapse avatar stack to a compact member count pill so the Room title stays readable */}
      <If
        when={narrow()}
        else={
          <View
            onMouseEnter={() => avatarGroupHovered.set(true)}
            onMouseLeave={() => {
              avatarGroupHovered.set(false);
              hoveredAvatarIndex.set(null);
            }}
            style={{ flexDirection: 'row', alignItems: 'center', marginRight: 4 }}
          >
            <Each of={shownMembers()} key={roomSeatId}>
              {(member, index) => {
                const isWorking = () => member().activity === 'working';
                const isWaiting = () =>
                  member().activity === 'waiting' || (member().pendingInteractions ?? 0) > 0;
                const isInspected = () => {
                  const open = props.inspecting();
                  return open !== null && seat(open) === roomSeatId(member());
                };
                const title = () => props.name(roomMemberId(member()));
                const tip = () => {
                  const status = isWaiting()
                    ? tr('Delivery waiting')
                    : isWorking()
                      ? tr('Delivery working')
                      : null;
                  return [title(), status ?? lastCheckText(member())].filter(Boolean).join(' · ');
                };
                const animateHover = () => platform.idiom !== 'terminal' && !reduceMotion();
                const avatarLiftStyle = () => {
                  if (!animateHover()) return {};
                  const active = hoveredAvatarIndex();
                  const hovered = avatarGroupHovered();
                  const i = index();
                  const dist = active === null ? null : Math.abs(i - active);
                  const liftY = dist === 0 ? -3 : dist === 1 ? -1.5 : 0;
                  const spreadX =
                    hovered && active !== null
                      ? i < active
                        ? -3
                        : i > active
                          ? 3
                          : 0
                      : hovered
                        ? (i - (shownMembers().length - 1) / 2) * 2
                        : 0;
                  const scale = dist === 0 ? 1.08 : 1;
                  const dur = hovered ? motion.hoverIn : motion.hoverOut;
                  const ease = hovered ? motion.ease : motion.easePop;
                  return {
                    transform: [{ translateX: spreadX }, { translateY: liftY }, { scale }],
                    transition: `transform ${dur}ms ${ease}`,
                  };
                };
                return (
                  <View
                    onMouseEnter={() => hoveredAvatarIndex.set(index())}
                    style={{
                      position: 'relative',
                      marginLeft: index() === 0 ? 0 : -6,
                      zIndex:
                        hoveredAvatarIndex() === index() ? 8 : isInspected() ? 6 : 5 - index(),
                      ...avatarLiftStyle(),
                    }}
                  >
                    <If when={isWorking() && !isInspected()}>
                      <BreathingMemberRing />
                    </If>
                    <Button
                      accessibilityLabel={title()}
                      tooltip={textTooltip(tip)}
                      selected={isInspected()}
                      onPress={() => props.onOpenAgent(roomMemberId(member()))}
                      style={{
                        borderRadius: 11,
                        borderWidth: 2,
                        borderColor: isInspected() ? C.accent : C.background,
                        overflow: 'hidden',
                      }}
                      hoverStyle={{ borderColor: C.accent }}
                      activeStyle={{ borderColor: C.accent, opacity: 0.85 }}
                      focusStyle={quietFocusStyle()}
                    >
                      <RoomAvatar
                        id={() => roomMemberId(member())}
                        name={title}
                        size={18}
                        fontSize={fontSizes.micro}
                        sessionId={props.sessionId}
                        avatarId={() => member().avatarId}
                      />
                    </Button>
                    <If when={isWaiting()}>
                      <BreathingWaitingDot />
                    </If>
                  </View>
                );
              }}
            </Each>
            <Button
              accessibilityLabel={tr('Room members')}
              tooltip={textTooltip(() => tr('Room members'))}
              onPress={props.onOpenMembers}
              style={{
                marginLeft: shownMembers().length > 0 ? -4 : 0,
                zIndex: 7,
                minWidth: 22,
                height: 22,
                paddingHorizontal: overflowCount() > 0 ? 5 : 0,
                borderRadius: radius(PILL),
                backgroundColor: C.surface,
                borderWidth: 1.5,
                borderColor: C.background,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              surface="filled"
              fill={C.surface}
              focusStyle={quietFocusStyle()}
            >
              <If
                when={overflowCount() > 0}
                else={<Icon name="plus" size={11} color={C.secondary} />}
              >
                <Text
                  style={{
                    fontSize: fontSizes.micro,
                    fontWeight: fontWeights.semibold,
                    color: C.secondary,
                  }}
                >
                  {'+' + String(overflowCount())}
                </Text>
              </If>
            </Button>
          </View>
        }
      >
        <Button
          accessibilityLabel={tr('Room members')}
          tooltip={textTooltip(() => tr('Room members'))}
          onPress={props.onOpenMembers}
          style={{
            ...controlStyle(),
            minHeight: headerBtnSize(),
            height: headerBtnSize(),
            paddingHorizontal: 8,
            paddingVertical: 0,
            borderRadius: radius(PILL),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            backgroundColor: C.surface,
          }}
          surface="filled"
          fill={C.surface}
          focusStyle={quietFocusStyle()}
        >
          <Icon name="rooms" size={13} color={C.secondary} />
          <Text style={{ ...captionTextStyle, color: C.secondary, fontWeight: fontWeights.medium }}>
            {String(activeMembers().length)}
          </Text>
        </Button>
      </If>

      {/* Overlay Pinned popover (only when pins exist, with a quiet dot instead of noisy count) */}
      <If when={props.pinned().length > 0}>
        <Popover
          open={pinnedOpen()}
          onOpenChange={({ open }) => {
            pinnedOpen.set(open);
            if (open) searchOpen.set(false);
          }}
          placement="bottom"
          align="end"
          offset={6}
          margin={8}
          {...dropdownMotionProps('bottom', 'end')}
          popupStyle={{ ...floatingStyle(), width: 340, maxHeight: 360, padding: 12, gap: 8 }}
          trigger={
            <Button
              accessibilityLabel={tr('Pinned messages')}
              tooltip={textTooltip(() => tr('Pinned messages'))}
              style={{
                ...controlStyle(),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
                position: 'relative',
                backgroundColor: pinnedOpen() ? stateLayer('selected') : 'transparent',
              }}
            >
              <Icon
                name="pin"
                size={13}
                color={pinnedOpen() ? C.accentText : C.muted}
                filled={pinnedOpen()}
              />
              <View
                accessibilityElementsHidden
                style={{
                  position: 'absolute',
                  top: 4,
                  right: 4,
                  width: 5,
                  height: 5,
                  borderRadius: 2.5,
                  backgroundColor: C.accent,
                }}
              />
            </Button>
          }
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon name="pin" size={12} color={C.accentText} />
            <Text
              style={{
                ...sectionHeaderTextStyle(),
                flex: 1,
              }}
            >
              {tr('Pinned messages')}
            </Text>
          </View>
          <View style={{ gap: 6 }}>
            <Each of={props.pinned()} key={(m) => m.id}>
              {(msg) => (
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <Button
                    accessibilityLabel={
                      formatRoomPreviewText(msg().content.text) || tr('View replied message')
                    }
                    onPress={() => {
                      pinnedOpen.set(false);
                      props.onJump(msg().id);
                    }}
                    style={{
                      flex: 1,
                      borderLeftWidth: 2,
                      borderLeftColor: C.accent,
                      paddingLeft: 8,
                      paddingVertical: 4,
                      borderRadius: radius(4),
                    }}
                  >
                    <Text style={[{ ...captionTextStyle, color: C.text }, { numberOfLines: 2 }]}>
                      {formatRoomPreviewText(msg().content.text)}
                    </Text>
                  </Button>
                  <If when={!props.guest}>
                    <Button
                      accessibilityLabel={tr('Unpin message')}
                      onPress={() => props.onUnpin(msg().id)}
                      style={{
                        ...controlStyle(),
                        minHeight: 22,
                        height: 22,
                        width: 22,
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Icon name="close" size={11} color={C.muted} />
                    </Button>
                  </If>
                </View>
              )}
            </Each>
          </View>
        </Popover>
      </If>

      {/* Overlay Search popover (never pushes message timeline) */}
      <If when={!props.guest}>
        <Popover
          open={searchOpen()}
          onOpenChange={({ open }) => {
            searchOpen.set(open);
            if (open) pinnedOpen.set(false);
          }}
          placement="bottom"
          align="end"
          offset={6}
          margin={8}
          {...dropdownMotionProps('bottom', 'end')}
          popupStyle={{ ...floatingStyle(), width: 340, maxHeight: 380, padding: 12, gap: 8 }}
          trigger={
            <Button
              accessibilityLabel={tr('Search messages')}
              tooltip={textTooltip(() => tr('Search messages'))}
              style={{
                ...controlStyle(),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: searchOpen() ? stateLayer('selected') : 'transparent',
              }}
            >
              <Icon
                name="search"
                size={13}
                color={searchOpen() ? C.accentText : C.muted}
                filled={searchOpen()}
              />
            </Button>
          }
        >
          <RoomSearchPopoverBody
            sessionId={props.sessionId}
            host={props.host}
            name={props.name}
            onJump={(id, searchText) => {
              searchOpen.set(false);
              props.onJump(id, searchText);
            }}
          />
        </Popover>
      </If>
      <If when={Boolean(props.onToggleInspector)}>
        <Button
          pressScale="icon"
          accessibilityLabel={tr('Inspector sections')}
          tooltip={textTooltip(() => tr('Inspector sections'))}
          selected={Boolean(props.inspectorOpen?.())}
          onPress={() => props.onToggleInspector?.()}
          style={{
            ...controlStyle(),
            minHeight: headerBtnSize(),
            height: headerBtnSize(),
            width: headerBtnSize(),
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: props.inspectorOpen?.() ? stateLayer('selected') : 'transparent',
          }}
        >
          <Icon name="panelRight" size={14} color={props.inspectorOpen?.() ? C.text : C.muted} />
        </Button>
      </If>
      <If when={Boolean(props.menuItems)}>
        <Menu
          align="end"
          offset={4}
          margin={8}
          {...dropdownMotionProps('bottom', 'end')}
          popupStyle={floatingStyle()}
          trigger={
            <Button
              accessibilityLabel={tr('Room actions')}
              style={{
                ...controlStyle(),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={quietFocusStyle()}
            >
              <Icon name="more" size={14} color={C.muted} />
            </Button>
          }
        >
          {props.menuItems}
        </Menu>
      </If>
    </View>
  );
}

export function roomAuthorName(
  message: AgentRoomMessage,
  name: (id: string) => string,
  joined = false,
): string {
  const author = message.author;
  switch (author.kind) {
    case 'guest_human':
      return author.displayName + ' · ' + tr('Guest');
    case 'guest_agent': {
      const fallback = tr('Guest agent');
      if (author.ownerName?.trim()) {
        return formatGuestAgentName(author.displayName, author.ownerName, fallback);
      }
      const resolved = name(`guest_agent_${author.membershipId}`);
      return resolved && resolved !== fallback
        ? resolved
        : formatGuestAgentName(author.displayName, undefined, fallback);
    }
    case 'remote_human':
      return joined ? name('human') : roomRootLabel([], author.rootId);
    case 'human':
      return joined ? name('human') : tr('You');
    case 'scheduled':
      return tr('Scheduled');
    default:
      return name(roomAuthorMember(message, joined)!);
  }
}

function RoomSearchPopoverBody(props: {
  sessionId: string;
  host: Host;
  name(id: string): string;
  onJump(messageId: string, query?: string): void;
}) {
  const query = signal('');
  const searchState = signal<RoomSearchState<SearchMatch>>({ kind: 'idle' });
  const showSearchLoading = delayed(() => searchState().kind === 'loading', LOADING_DELAY_MS);
  let alive = true;
  let gen = 0;

  cleanup(() => {
    alive = false;
    gen += 1;
  });

  effect(() => {
    const q = query().trim();
    const current = ++gen;
    const next = beginRoomSearch<SearchMatch>(q);
    searchState.set(next);
    if (next.kind !== 'loading') return;
    void props.host
      .query('agent', 'roomSearch', { sessionId: props.sessionId, query: q, limit: 25 })
      .then((res) => {
        if (alive && current === gen) {
          searchState.set(resolveRoomSearchSuccess(q, res.items));
        }
      })
      .catch((reason) => {
        if (alive && current === gen) {
          const message = (reason instanceof Error ? reason.message : String(reason)).trim();
          searchState.set({ kind: 'error', query: q, message: message || tr('Search failed') });
        }
      });
  });

  const visibleResults = () => {
    const state = searchState();
    return state.kind === 'results' ? state.items.slice(0, 8) : [];
  };

  return (
    <View style={{ gap: 8 }}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 6,
          paddingHorizontal: 8,
          height: 30,
          borderRadius: inputBorderRadius(),
          borderWidth: lineWidth(),
          borderColor: C.line,
          backgroundColor: C.background,
        }}
      >
        <Icon name="search" size={13} color={C.muted} />
        <Input
          autoFocus={
            platform.idiom !== 'terminal' && platform.idiom !== 'phone' && platform.idiom !== 'pad'
          }
          accessibilityLabel={tr('Search messages')}
          placeholder={tr('rooms.search_messages')}
          value={query()}
          onChange={({ value }) => query.set(value)}
          style={{
            ...captionTextStyle,
            color: C.text,
            placeholderColor: C.muted,
            backgroundColor: 'transparent',
            borderWidth: 0,
            paddingHorizontal: 0,
            paddingVertical: 0,
            flex: 1,
          }}
        />
        <If when={showSearchLoading()}>
          <LoadingIndicator size={12} />
        </If>
        <SearchClearButton compact visible={query().length > 0} onPress={() => query.set('')} />
      </View>
      <If when={searchState().kind === 'error'}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>
          {(() => {
            const state = searchState();
            return state.kind === 'error' ? state.message : '';
          })()}
        </Text>
      </If>
      <If when={searchState().kind === 'empty'}>
        <Text style={{ ...captionTextStyle, color: C.muted, paddingHorizontal: 4 }}>
          {tr('No matching messages')}
        </Text>
      </If>
      <If when={searchState().kind === 'results'}>
        <View style={{ gap: 4 }}>
          <Each of={visibleResults()} key={(m) => m.message.id}>
            {(match) => (
              <Button
                accessibilityLabel={formatRoomPreviewText(match().snippet)}
                onPress={() => {
                  const state = searchState();
                  if (state.kind === 'results' && state.query === query().trim()) {
                    props.onJump(match().message.id, state.query || undefined);
                  }
                }}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 6,
                  paddingHorizontal: 8,
                  paddingVertical: 5,
                  borderRadius: radius(6),
                }}
              >
                <Text
                  style={{
                    ...captionTextStyle,
                    fontWeight: fontWeights.medium,
                    color: C.secondary,
                  }}
                >
                  {roomAuthorName(match().message, props.name)}
                </Text>
                <Text
                  style={[{ ...captionTextStyle, color: C.text, flex: 1 }, { numberOfLines: 1 }]}
                >
                  {formatRoomPreviewText(match().snippet)}
                </Text>
              </Button>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

/**
 * Delivery alerts on a Room message: waiting / failed / non-self rejected need attention,
 * stopped confirms an applied stop, and a stop pill appears while local deliveries are stoppable.
 */
export function RoomDeliveryStrip(props: {
  states: readonly AgentRoomDeliveryState[];
  name(id: string): string;
  align?: 'left' | 'right';
  onOpenAgent(id: string): void;
  onStop?: () => void;
  stopping?: boolean;
}) {
  const actionable = () =>
    props.states.filter(
      (s) =>
        s.kind === 'waiting' ||
        s.kind === 'failed' ||
        (s.kind === 'rejected' && s.reason !== 'agent_room_self_mention'),
    );
  const stopped = () => props.states.filter((s) => s.kind === 'stopped');
  const stoppable = () => (props.onStop ? roomStoppableDeliveries(props.states) : []);
  const stoppingDeliveries = () => roomStoppingDeliveries(props.states);
  const stopTargets = () =>
    [...new Set(stoppable().map((s) => props.name(s.sessionId)))].join(', ');

  return (
    <If
      when={
        actionable().length > 0 ||
        stopped().length > 0 ||
        stoppable().length > 0 ||
        stoppingDeliveries().length > 0
      }
    >
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          justifyContent: props.align === 'right' ? 'flex-end' : 'flex-start',
          gap: 6,
          marginTop: 4,
        }}
      >
        <Each of={actionable()} key={(s) => s.sessionId + ':' + s.kind}>
          {(st) => {
            const targetName = () => props.name(st().sessionId);
            const label = () => {
              const s = st();
              switch (s.kind) {
                case 'waiting':
                  return tr('Delivery waiting');
                case 'failed':
                  return s.reason ?? tr('Delivery failed');
                case 'rejected': {
                  const key = roomDeliveryReasonKey(s.reason);
                  return key ? tr(key) : s.reason;
                }
                default:
                  return '';
              }
            };
            const color = () => (st().kind === 'waiting' ? C.warning : C.danger);
            return (
              <Button
                accessibilityLabel={targetName() + ': ' + label()}
                onPress={() => props.onOpenAgent(st().sessionId)}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: radius(PILL),
                  backgroundColor: color() + '16',
                }}
                hoverStyle={{ backgroundColor: color() + '24' }}
                activeStyle={{ backgroundColor: color() + '34' }}
                focusStyle={quietFocusStyle()}
              >
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    backgroundColor: color(),
                  }}
                />
                <Text style={{ fontSize: fontSizes.small, color: color() }}>
                  {'@' + targetName() + ' · ' + label()}
                </Text>
              </Button>
            );
          }}
        </Each>
        <Each of={stopped()} key={(s) => s.sessionId + ':stopped'}>
          {(st) => (
            <Button
              accessibilityLabel={props.name(st().sessionId) + ': ' + tr('Stopped')}
              onPress={() => props.onOpenAgent(st().sessionId)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                paddingHorizontal: 8,
                paddingVertical: 3,
                borderRadius: radius(PILL),
                backgroundColor: C.muted + '14',
              }}
              hoverStyle={{ backgroundColor: C.muted + '22' }}
              activeStyle={{ backgroundColor: C.muted + '30' }}
              focusStyle={quietFocusStyle()}
            >
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: C.muted,
                }}
              />
              <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
                {'@' + props.name(st().sessionId) + ' · ' + tr('Stopped')}
              </Text>
            </Button>
          )}
        </Each>
        <Each of={stoppingDeliveries()} key={(s) => s.sessionId + ':stopping'}>
          {(st) => (
            <Button
              accessibilityLabel={props.name(st().sessionId) + ': ' + tr('Stopping…')}
              onPress={() => props.onOpenAgent(st().sessionId)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                paddingHorizontal: 8,
                paddingVertical: 3,
                borderRadius: radius(PILL),
                backgroundColor: C.muted + '14',
              }}
              hoverStyle={{ backgroundColor: C.muted + '22' }}
              activeStyle={{ backgroundColor: C.muted + '30' }}
              focusStyle={quietFocusStyle()}
            >
              <LoadingIndicator size={10} color={C.muted} label={tr('Stopping…')} />
              <Text style={{ fontSize: fontSizes.small, color: C.muted }}>
                {'@' + props.name(st().sessionId) + ' · ' + tr('Stopping…')}
              </Text>
            </Button>
          )}
        </Each>
        <If when={stoppable().length > 0}>
          <Button
            accessibilityLabel={props.stopping ? tr('Stopping…') : tr('Stop')}
            disabled={props.stopping}
            tooltip={textTooltip(() => stopTargets())}
            onPress={() => props.onStop?.()}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingHorizontal: 8,
              paddingVertical: 3,
              borderRadius: radius(PILL),
              backgroundColor: props.stopping ? C.muted + '14' : C.danger + '12',
            }}
            hoverStyle={{ backgroundColor: props.stopping ? C.muted + '22' : C.danger + '20' }}
            activeStyle={{ backgroundColor: props.stopping ? C.muted + '30' : C.danger + '2e' }}
            focusStyle={quietFocusStyle()}
          >
            <If when={props.stopping} else={<Icon name="stop" size={10} color={C.danger} />}>
              <LoadingIndicator size={10} color={C.muted} label={tr('Stopping…')} />
            </If>
            <Text style={{ fontSize: fontSizes.small, color: props.stopping ? C.muted : C.danger }}>
              {props.stopping ? tr('Stopping…') : tr('Stop')}
            </Text>
          </Button>
        </If>
      </View>
    </If>
  );
}

export function RoomMentionStrip(props: {
  mentions: readonly string[];
  name(id: string): string;
  align?: 'left' | 'right';
  onOpenAgent(id: string): void;
}) {
  const pillFill = () => C.raised;
  const accentLabel = () => filledButtonAccentColor(pillFill());
  return (
    <If when={props.mentions.length > 0}>
      <View
        style={{
          flexDirection: 'row',
          flexWrap: 'wrap',
          justifyContent: props.align === 'right' ? 'flex-end' : 'flex-start',
          gap: 6,
          maxWidth: '100%',
        }}
      >
        <Each of={props.mentions} key={(id) => id}>
          {(mention) => {
            const label = () => '@' + props.name(mention());
            const human = () => isHumanRoomMember({ sessionId: mention() });
            return (
              <If
                when={!human()}
                else={
                  <View
                    style={{
                      maxWidth: '100%',
                      paddingHorizontal: 8,
                      paddingVertical: 3,
                      borderRadius: radius(PILL),
                      backgroundColor: pillFill(),
                      borderWidth: lineWidth(),
                      borderColor: C.lineSoft,
                    }}
                  >
                    <Text
                      style={[
                        { fontSize: fontSizes.small, color: C.secondary },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {label()}
                    </Text>
                  </View>
                }
              >
                <Button
                  accessibilityLabel={label()}
                  onPress={() => props.onOpenAgent(mention())}
                  style={{
                    maxWidth: '100%',
                    paddingHorizontal: 8,
                    paddingVertical: 3,
                    borderRadius: radius(PILL),
                    backgroundColor: pillFill(),
                    borderWidth: lineWidth(),
                    borderColor: C.lineSoft,
                  }}
                  hoverStyle={{ backgroundColor: layered(pillFill(), 'hover') }}
                  activeStyle={{ backgroundColor: layered(pillFill(), 'press') }}
                  focusStyle={quietFocusStyle()}
                >
                  <Text
                    style={[
                      { fontSize: fontSizes.small, color: accentLabel() },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {label()}
                  </Text>
                </Button>
              </If>
            );
          }}
        </Each>
      </View>
    </If>
  );
}

/** Calm single-line organic presence indicator at the bottom of the timeline when Agents are working. */
export function RoomWorkingFooter(props: {
  sessionId?: string;
  members(): readonly AgentRoomMember[];
  onOpenAgent(id: string): void;
}) {
  const working = () =>
    props.members().filter((m) => !m.unavailable && !m.archived && m.activity === 'working');
  const summary = () =>
    tr('Members working', {
      names: working()
        .map((m) => m.title)
        .join(', '),
    });
  return (
    <If when={working().length > 0}>
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 8,
          paddingTop: 6,
          paddingLeft: 48,
        }}
      >
        <View style={{ flexDirection: 'row', alignItems: 'center' }}>
          <Each of={working().slice(0, 3)} key={roomSeatId}>
            {(member, idx) => {
              const pulse = useBreathingStyle(false);
              return (
                <Button
                  accessibilityLabel={member().title || tr('Untitled conversation')}
                  onPress={() => props.onOpenAgent(roomMemberId(member()))}
                  style={[
                    {
                      marginLeft: idx() === 0 ? 0 : -4,
                      borderRadius: 9,
                      borderWidth: 1.5,
                      borderColor: C.background,
                      overflow: 'hidden',
                    },
                    pulse,
                  ]}
                >
                  <RoomAvatar
                    id={() => roomMemberId(member())}
                    name={() => member().title}
                    size={15}
                    fontSize={fontSizes.micro}
                    sessionId={props.sessionId}
                    avatarId={() => member().avatarId}
                  />
                </Button>
              );
            }}
          </Each>
        </View>
        <AgentLoader state={() => 'working'} size={16} surface={() => C.panel} />
        <ShimmerText text={summary()} style={captionTextStyle} />
      </View>
    </If>
  );
}

/** Distinctive quiet seating table shown in a fresh, empty Room. */
export function RoomEmptySeating(props: {
  sessionId?: string;
  name(id: string): string;
  members(): readonly AgentRoomMember[];
  onOpenAgent(id: string): void;
  onOpenMembers(): void;
}) {
  const active = () => props.members().filter((m) => !m.unavailable && !m.archived);
  return (
    <View
      style={{
        alignItems: 'center',
        justifyContent: 'center',
        paddingVertical: 72,
        gap: 14,
      }}
    >
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 10 }}>
        <If
          when={active().length > 0}
          else={
            <Each of={[0, 1, 2]} key={(i) => i}>
              {() => (
                <Button
                  accessibilityLabel={tr('Room members')}
                  onPress={props.onOpenMembers}
                  style={{
                    width: 38,
                    height: 38,
                    borderRadius: radius(PILL),
                    borderWidth: lineWidth(),
                    borderStyle: 'dashed',
                    borderColor: C.line,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  hoverStyle={{ backgroundColor: stateLayer('hover'), borderColor: C.accent }}
                  activeStyle={{ backgroundColor: stateLayer('press'), borderColor: C.accent }}
                >
                  <Icon name="plus" size={14} color={C.muted} />
                </Button>
              )}
            </Each>
          }
        >
          <Each of={active().slice(0, 6)} key={roomSeatId}>
            {(member) => (
              <Button
                accessibilityLabel={props.name(roomMemberId(member()))}
                tooltip={textTooltip(() => props.name(roomMemberId(member())))}
                onPress={() => props.onOpenAgent(roomMemberId(member()))}
                style={{ borderRadius: 19, overflow: 'hidden' }}
                hoverStyle={{ opacity: 0.9 }}
                activeStyle={{ opacity: 0.78 }}
              >
                <RoomAvatar
                  id={() => roomMemberId(member())}
                  name={() => props.name(roomMemberId(member()))}
                  size={38}
                  fontSize={fontSizes.title}
                  fontWeight={fontWeights.medium}
                  sessionId={props.sessionId}
                  avatarId={() => member().avatarId}
                />
              </Button>
            )}
          </Each>
        </If>
      </View>
      <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Take a seat hint')}</Text>
    </View>
  );
}

/** Modal for managing Room roster: add existing sessions, remove members, or add from a Role. */
export function RoomMembersModal(props: {
  guest?: boolean;
  guestMode?: 'collaborate' | 'chat_only';
  guestLocalSessionId?(): string | undefined;
  guestReadOnly?(): boolean;
  onGuestChanged?(): void;
  membershipId?: string;
  hostName?: string;
  link?: () => RoomLink | null;
  localOwner?: boolean;
  sessionId: string;
  workspacePath: string | undefined;
  host: Pick<Host, 'query' | 'control'> & Partial<Pick<Host, 'subscribe' | 'rootId'>>;
  directory?: RoomDirectory;
  ownerDisplayName?: () => string | undefined;
  name(id: string): string;
  ownerAvatarId?(): string | undefined;
  members(): readonly AgentRoomMember[];
  defaultResponder?(): string | null;
  onSetDefaultResponder?(memberSessionId: string | null): Promise<void>;
  searchSessions(query: string): Promise<AgentSession[]>;
  onOpenAgent(id: string): void;
  onChanged(): Promise<void>;
  onClose(): void;
}) {
  const query = signal('');
  const candidateRoot = signal<string | null>(null);
  const candidates = signal<{ session: AgentSession; rootId?: string }[]>([]);
  const roots = () => props.directory?.roots() ?? [];
  const remoteRoots = () =>
    roots().filter(
      (root) =>
        root.rootId !== props.directory?.rootId() &&
        root.connected &&
        root.endpoints.includes('agent'),
    );
  const selectedRoot = () =>
    remoteRoots().some((root) => root.rootId === candidateRoot()) ? candidateRoot() : null;

  const roles = signal<RoleSummary[]>([]);
  const useWorktree = signal(false);
  const busy = signal(false);
  const error = signal('');
  const editingId = signal<string | null>(null);
  const renameDraft = signal('');
  const pickingGuestAgent = signal(false);
  const guestAgentQuery = signal('');
  const guestAgentBaka = signal<{ id: string; title: string } | null>(null);
  const guestAgentCandidates = signal<AgentSession[]>([]);
  const selectedGuestSession = signal<{ id: string; title: string } | null>(null);
  const guestAgentTitleDraft = signal('');
  let guestAgentGen = 0;
  let guestBakaLoaded = false;
  let gen = 0;
  let alive = true;
  let roleStream: { close(): Promise<void> } | null = null;

  cleanup(() => {
    alive = false;
    void roleStream?.close().catch(() => {});
    roleStream = null;
  });

  void (async () => {
    try {
      if (props.guest) return;
      if (!props.host.subscribe) throw new Error('no subscribe');
      const stream = await props.host.subscribe('agent', 'watchRoles', {
        sessionId: props.sessionId,
      });
      if (!alive) {
        await stream.close().catch(() => {});
        return;
      }
      roleStream = stream;
      for (;;) {
        const snapshot = await stream.next();
        if (!alive || snapshot === null) break;
        roles.set(visibleRoomRoles(snapshot.roles));
      }
    } catch {
      try {
        const result = await props.host.query('agent', 'roles', { sessionId: props.sessionId });
        if (alive) roles.set(visibleRoomRoles(result.roles));
      } catch {
        // Ignore if role discovery fails.
      }
    }
  })();

  effect(() => {
    const q = query();
    if (props.guest) return;
    const rootId = selectedRoot();
    const current = ++gen;
    candidates.set([]);
    const search =
      rootId && props.directory ? props.directory.searchAgents(rootId, q) : props.searchSessions(q);
    void search
      .then((list) => {
        if (current === gen)
          candidates.set(list.map((session) => ({ session, rootId: rootId ?? undefined })));
      })
      .catch((reason) => {
        if (current === gen) error.set(reason instanceof Error ? reason.message : String(reason));
      });
  });

  effect(() => {
    if (!props.guest || !pickingGuestAgent()) return;
    const q = guestAgentQuery();
    const current = ++guestAgentGen;
    if (!guestBakaLoaded) {
      guestBakaLoaded = true;
      void props.host
        .query('agent', 'bakaOutbox', { limit: 0 })
        .then(async (head) => {
          if (!alive || !head.sessionId) return;
          let title = tr('Local Baka');
          try {
            const meta = (
              await props.host.query('agent', 'sessionMetadata', {
                sessionIds: [head.sessionId],
              })
            ).sessions[0];
            if (meta?.title) title = meta.title;
          } catch {
            // Keep fallback label.
          }
          if (alive) {
            guestAgentBaka.set({ id: head.sessionId, title });
            if (!selectedGuestSession() && props.guestLocalSessionId?.() === head.sessionId) {
              selectedGuestSession.set({ id: head.sessionId, title });
            }
          }
        })
        .catch(() => {});
    }
    void props
      .searchSessions(q)
      .then((list) => {
        if (!alive || current !== guestAgentGen) return;
        const filtered = list
          .filter((s) => !s.archived && !s.incognito && s.kind !== 'room')
          .slice(0, 8);
        guestAgentCandidates.set(filtered);
        if (!selectedGuestSession()) {
          const currentBoundId = props.guestLocalSessionId?.();
          const matched = currentBoundId
            ? filtered.find((s) => s.id === currentBoundId)
            : undefined;
          if (matched) selectedGuestSession.set({ id: matched.id, title: matched.title });
        }
      })
      .catch((reason) => {
        if (alive && current === guestAgentGen) {
          error.set(reason instanceof Error ? reason.message : String(reason));
        }
      });
  });

  const activeMembers = () => props.members().filter((m) => !m.unavailable && !m.archived);
  const ownerDisplayName = () => props.ownerDisplayName?.()?.trim() || undefined;
  const canManageGuestAgent = () =>
    Boolean(props.guest && props.membershipId && props.guestMode === 'collaborate');
  const guestMutationsDisabled = () => busy() || Boolean(props.guestReadOnly?.());
  const ownGuestAgent = () =>
    activeMembers().find((m) => {
      const visitor = guestMember(m.sessionId);
      return visitor?.[1] === 'guest_agent' && visitor[2] === props.membershipId;
    });
  const openGuestAgentPicker = (currentAgent?: AgentRoomMember) => {
    if (guestMutationsDisabled()) return;
    cancelRename();
    error.set('');
    guestAgentQuery.set('');
    guestAgentTitleDraft.set(currentAgent?.title ?? '');
    const boundId = props.guestLocalSessionId?.();
    const baka = guestAgentBaka();
    if (boundId && baka && baka.id === boundId) {
      selectedGuestSession.set(baka);
    } else if (boundId) {
      const existing = guestAgentCandidates().find((s) => s.id === boundId);
      selectedGuestSession.set(existing ? { id: existing.id, title: existing.title } : null);
    } else {
      selectedGuestSession.set(baka);
    }
    pickingGuestAgent.set(true);
  };
  const closeGuestAgentPicker = () => {
    pickingGuestAgent.set(false);
    guestAgentQuery.set('');
    guestAgentTitleDraft.set('');
    selectedGuestSession.set(null);
  };
  const saveGuestAgent = async () => {
    const picked = selectedGuestSession();
    if (!picked || guestMutationsDisabled()) return;
    busy.set(true);
    error.set('');
    try {
      const customTitle = guestAgentTitleDraft().trim();
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'set_guest_agent',
              localSessionId: picked.id,
              ...(customTitle ? { agentTitle: customTitle } : {}),
            },
          })
        ).reply,
      );
      closeGuestAgentPicker();
      await props.onChanged();
      props.onGuestChanged?.();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const unbindGuestAgent = async () => {
    if (guestMutationsDisabled()) return;
    busy.set(true);
    error.set('');
    try {
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'set_guest_agent',
              localSessionId: null,
            },
          })
        ).reply,
      );
      cancelRename();
      closeGuestAgentPicker();
      await props.onChanged();
      props.onGuestChanged?.();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const memberLabel = (member: AgentRoomMember) =>
    props.guest || member.rootId || guestMember(member.sessionId)
      ? props.name(roomMemberId(member))
      : member.title;
  const canRenameMember = (member: AgentRoomMember) => {
    if (member.unavailable) return false;
    if (!props.guest) return true;
    const visitor = guestMember(member.sessionId);
    return Boolean(visitor && visitor[2] === props.membershipId);
  };
  const startRenameOwner = () => {
    error.set('');
    editingId.set('human');
    renameDraft.set(ownerDisplayName() ?? '');
  };
  const avatarTarget = (member: AgentRoomMember) =>
    roomAvatarTargetForMember(member, { guest: props.guest, membershipId: props.membershipId });
  const uploadAvatar = async (target: RoomAvatarTarget) => {
    if (busy()) return;
    error.set('');
    let dataBase64: string | null;
    try {
      dataBase64 = await pickRoomAvatarBase64();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
      return;
    }
    if (!dataBase64) return;
    busy.set(true);
    try {
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'set_member_avatar',
              target,
              dataBase64,
            },
          })
        ).reply,
      );
      await props.onChanged();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const clearAvatar = async (target: RoomAvatarTarget) => {
    if (busy()) return;
    busy.set(true);
    error.set('');
    try {
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'clear_member_avatar',
              target,
            },
          })
        ).reply,
      );
      await props.onChanged();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const isOwnGuestAgent = (member: AgentRoomMember) => {
    const visitor = guestMember(member.sessionId);
    return Boolean(
      canManageGuestAgent() &&
        visitor &&
        visitor[1] === 'guest_agent' &&
        visitor[2] === props.membershipId,
    );
  };
  const startRename = (member: AgentRoomMember) => {
    error.set('');
    editingId.set(roomSeatId(member));
    renameDraft.set(member.title);
  };
  const cancelRename = () => {
    editingId.set(null);
    renameDraft.set('');
  };
  const saveOwnerRename = async () => {
    if (props.guest || busy()) return;
    const next = renameDraft().trim();
    if (next === (ownerDisplayName() ?? '')) {
      cancelRename();
      return;
    }
    busy.set(true);
    error.set('');
    try {
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'rename_member',
              sessionId: 'human',
              displayName: next,
            },
          })
        ).reply,
      );
      cancelRename();
      await props.onChanged();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const saveRename = async (member: AgentRoomMember) => {
    if (busy() || !canRenameMember(member)) return;
    const visitor = guestMember(member.sessionId);
    const next = renameDraft().trim();
    if (visitor) {
      if (!next) return;
      if (next === member.title) {
        cancelRename();
        return;
      }
    } else if (next === member.title) {
      cancelRename();
      return;
    }
    busy.set(true);
    error.set('');
    try {
      const action = visitor
        ? visitor[1] === 'guest_agent'
          ? {
              kind: 'rename_guest_member' as const,
              membershipId: visitor[2]!,
              agentTitle: next,
            }
          : {
              kind: 'rename_guest_member' as const,
              membershipId: visitor[2]!,
              humanDisplayName: next,
            }
        : {
            kind: 'rename_member' as const,
            ...(member.rootId ? { rootId: member.rootId } : {}),
            sessionId: member.sessionId,
            displayName: next,
          };
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action,
          })
        ).reply,
      );
      cancelRename();
      await props.onChanged();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };
  const addableSessions = () => {
    const existing = new Set(activeMembers().map(roomMemberId));
    return candidates()
      .filter(
        ({ session, rootId }) =>
          !session.incognito &&
          !session.archived &&
          session.kind !== 'room' &&
          !existing.has(roomSessionId(session.id, rootId)),
      )
      .slice(0, 8);
  };

  const restoreMember = async (sessionId: string) => {
    try {
      const { session } = await props.host.query('agent', 'observe', { sessionId });
      const result = roomResult<Output<'agent', 'changeSession'>>(
        (
          await props.host.control('changeSession', {
            sessionId,
            expectedRevision: session.revision,
            action: 'restore',
          })
        ).reply,
      );
      if (result.kind !== 'changed') throw new Error(result.kind);
    } catch (reason) {
      toast.show({
        tone: 'danger',
        message: reason instanceof Error ? reason.message : String(reason),
      });
    }
  };

  const changeMember = async (change: RoomMemberChange) => {
    busy.set(true);
    error.set('');
    try {
      const result = await changeRoomMember(props.host, props.sessionId, change, async (rootId) =>
        createHost((await scopeRoot(rootId)) as unknown as UiHost),
      );
      if (change.kind === 'remove' && result.kind === 'members_removed') {
        const { sessionId } = change;
        const title = props.name(sessionId);
        if (result.archived.includes(sessionId)) {
          props.onClose();
          toast.show({
            message: tr('Archived “{title}”', { title }),
            actions: [{ label: tr('Undo'), onPress: () => void restoreMember(sessionId) }],
          });
        } else if (result.promoted.includes(sessionId)) {
          props.onClose();
          toast.show({ message: tr('Moved “{title}” to Conversations', { title }) });
        }
      }
      await props.onChanged();
    } catch (reason) {
      const message = reason instanceof Error ? reason.message : String(reason);
      if (alive) error.set(message);
      else toast.show({ tone: 'danger', message });
    } finally {
      busy.set(false);
    }
  };

  const pendingRoleSessions = new Map<string, string>();

  const spawnRole = async (role: RoleSummary) => {
    busy.set(true);
    error.set('');
    try {
      let sessionId = pendingRoleSessions.get(role.slug);
      if (!sessionId) {
        const workspace =
          (useWorktree() || role.workspace === 'worktree') && props.workspacePath
            ? { kind: 'isolated_git' as const, path: props.workspacePath }
            : { kind: 'session' as const, sessionId: props.sessionId };
        const created = roomResult<AgentCreated>(
          (
            await props.host.control('create', {
              kind: 'agent',
              homeRoom: { kind: 'local', roomSessionId: props.sessionId },
              title: role.name,
              labels: [],
              role: role.slug,
              roleLocation: role.location,
              workspace,
            })
          ).reply,
        );
        if (created.kind !== 'created') throw new Error(created.reason ?? created.kind);
        sessionId = created.session.id;
        pendingRoleSessions.set(role.slug, sessionId);
      }
      roomResult(
        (
          await props.host.control('roomManage', {
            sessionId: props.sessionId,
            action: {
              kind: 'add_members',
              memberSessionIds: [sessionId],
            },
          })
        ).reply,
      );
      pendingRoleSessions.delete(role.slug);
      rememberUsedRole(role.slug, props.host.rootId);
      await props.onChanged();
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      busy.set(false);
    }
  };

  return (
    <ModalDialog
      size="form"
      dismissOnBackdrop
      onCancel={() => {
        if (busy()) return;
        if (editingId()) {
          cancelRename();
          return;
        }
        if (pickingGuestAgent()) {
          closeGuestAgentPicker();
          return;
        }
        props.onClose();
      }}
    >
      <DialogHeader
        title={tr('Room members')}
        trailing={<DialogClose disabled={busy()} onPress={props.onClose} />}
      />
      <Scroll style={{ flexShrink: 1, minHeight: 0 }} contentStyle={{ gap: 12 }}>
        <If when={props.guest && (props.hostName || props.link?.())}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              paddingHorizontal: 10,
              paddingVertical: 7,
              borderRadius: radius(8),
              backgroundColor: C.raised,
            }}
          >
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {props.hostName ? tr('Hosted by {name}', { name: props.hostName }) : tr('Connection')}
            </Text>
            <If when={props.link?.()}>
              {(link) => (
                <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                  <View
                    accessibilityElementsHidden
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: 3,
                      backgroundColor: roomLinkTone(link()),
                    }}
                  />
                  <Text style={{ ...captionTextStyle, color: C.text }}>
                    {roomLinkLabel(link())}
                  </Text>
                </View>
              )}
            </If>
          </View>
        </If>
        <If when={props.localOwner}>
          <RoomInvites
            members={props.members}
            host={props.host}
            sessionId={props.sessionId}
            onClose={props.onClose}
          />
        </If>
        <If when={!props.guest}>
          <View
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 6,
              borderRadius: radius(8),
              backgroundColor: C.raised,
            }}
          >
            <RoomAvatar
              id="human"
              name={() => ownerDisplayName() || tr('You')}
              size={28}
              fontSize={fontSizes.caption}
              sessionId={props.sessionId}
              avatarId={() => props.ownerAvatarId?.()}
            />
            <If
              when={editingId() === 'human'}
              else={
                <>
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text style={[{ ...bodyTextStyle, color: C.text }, { numberOfLines: 1 }]}>
                      {ownerDisplayName() || tr('You')}
                    </Text>
                    <Text style={{ ...captionTextStyle, color: C.muted }}>
                      {ownerDisplayName() ? tr('You') : tr('Room owner')}
                    </Text>
                  </View>
                  <If when={platform.idiom !== 'terminal'}>
                    <Button
                      accessibilityLabel={tr('Change avatar')}
                      tooltip={textTooltip(() => tr('Change avatar'))}
                      disabled={busy()}
                      onPress={() => void uploadAvatar({ kind: 'owner' })}
                      style={{ ...controlStyle(), minHeight: 24 }}
                      surface="filled"
                      fill={C.raised}
                    >
                      <Icon name="camera" size={13} color={C.muted} />
                    </Button>
                  </If>
                  <If when={Boolean(props.ownerAvatarId?.())}>
                    <Button
                      accessibilityLabel={tr('Remove avatar')}
                      tooltip={textTooltip(() => tr('Remove avatar'))}
                      disabled={busy()}
                      onPress={() => void clearAvatar({ kind: 'owner' })}
                      style={{ ...controlStyle(), minHeight: 24 }}
                      surface="filled"
                      fill={C.raised}
                    >
                      <Icon name="trash" size={13} color={C.muted} />
                    </Button>
                  </If>
                  <Button
                    accessibilityLabel={tr('Rename')}
                    tooltip={textTooltip(() => tr('Rename'))}
                    disabled={busy()}
                    onPress={startRenameOwner}
                    style={{ ...controlStyle(), minHeight: 24 }}
                    surface="filled"
                    fill={C.raised}
                  >
                    <Icon name="edit" size={13} color={C.muted} />
                  </Button>
                </>
              }
            >
              <Input
                autoFocus
                accessibilityLabel={tr('Display name')}
                placeholder={tr('You')}
                value={renameDraft()}
                readonly={busy()}
                onChange={({ value }) => {
                  renameDraft.set(value);
                  error.set('');
                }}
                onSubmit={() => void saveOwnerRename()}
                style={{
                  ...inputTextStyle,
                  flex: 1,
                  minWidth: 0,
                  color: C.text,
                  placeholderColor: C.muted,
                  backgroundColor: C.sheet,
                  borderWidth: lineWidth(),
                  borderColor: C.line,
                  borderRadius: inputBorderRadius(),
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                }}
                focusStyle={{ borderColor: C.accent }}
              />
              <Button
                accessibilityLabel={tr('Save')}
                tooltip={textTooltip(() => tr('Save'))}
                disabled={busy()}
                onPress={() => void saveOwnerRename()}
                style={{ ...controlStyle(), minHeight: 24 }}
                surface="filled"
                fill={C.raised}
              >
                <Icon name="check" size={13} color={C.accentText} />
              </Button>
              <Button
                accessibilityLabel={tr('Cancel')}
                tooltip={textTooltip(() => tr('Cancel'))}
                disabled={busy()}
                onPress={cancelRename}
                style={{ ...controlStyle(), minHeight: 24 }}
                surface="filled"
                fill={C.raised}
              >
                <Icon name="close" size={13} color={C.muted} />
              </Button>
            </If>
          </View>
        </If>
        <If when={activeMembers().length === 0}>
          <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('No members yet')}</Text>
        </If>
        <Each of={activeMembers()} key={roomSeatId}>
          {(member) => (
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                paddingVertical: 6,
                borderRadius: radius(8),
                backgroundColor: C.raised,
              }}
            >
              <RoomAvatar
                id={() => roomMemberId(member())}
                name={() => memberLabel(member())}
                size={28}
                fontSize={fontSizes.caption}
                sessionId={props.sessionId}
                avatarId={() => member().avatarId}
              />
              <If
                when={editingId() === roomSeatId(member())}
                else={
                  <>
                    <Button
                      accessibilityLabel={memberLabel(member())}
                      tooltip={textTooltip(() =>
                        (member().sharedRooms?.length ?? 0) > 0
                          ? member()
                              .sharedRooms!.map((r) => r.title)
                              .join(', ')
                          : undefined,
                      )}
                      onPress={() => {
                        props.onClose();
                        props.onOpenAgent(roomMemberId(member()));
                      }}
                      style={{ flex: 1, minWidth: 0 }}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Text
                          style={[
                            { ...bodyTextStyle, color: C.text, flexShrink: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {memberLabel(member())}
                        </Text>
                        <If
                          when={
                            !isHumanRoomMember(member()) &&
                            props.defaultResponder?.() === roomMemberId(member())
                          }
                        >
                          <View
                            style={{
                              paddingHorizontal: 6,
                              paddingVertical: 1,
                              borderRadius: radius(PILL),
                              backgroundColor: stateLayer('selected'),
                            }}
                          >
                            <Text
                              style={{
                                fontSize: fontSizes.small,
                                fontWeight: fontWeights.medium,
                                color: C.accentText,
                              }}
                            >
                              {tr('Default')}
                            </Text>
                          </View>
                        </If>
                      </View>
                      <If
                        when={
                          [
                            lastCheckText(member()),
                            member().roleName,
                            member().backendLabel,
                          ].filter(Boolean).length > 0
                        }
                      >
                        <Text
                          style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}
                        >
                          {[lastCheckText(member()), member().roleName, member().backendLabel]
                            .filter(Boolean)
                            .join(' · ')}
                        </Text>
                      </If>
                      <If when={(member().sharedRooms?.length ?? 0) > 0}>
                        <Text
                          style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}
                        >
                          {tr('{count, plural, one {Also in # room} other {Also in # rooms}}', {
                            count: member().sharedRooms!.length,
                          })}
                        </Text>
                      </If>
                    </Button>
                    <If
                      when={
                        !props.guest &&
                        !isHumanRoomMember(member()) &&
                        Boolean(props.onSetDefaultResponder)
                      }
                    >
                      {() => {
                        const isDefault = () =>
                          props.defaultResponder?.() === roomMemberId(member());
                        return (
                          <Button
                            testID={`room-member-default-${roomMemberId(member())}`}
                            accessibilityLabel={
                              isDefault()
                                ? tr('Remove as default Agent')
                                : tr('Set as default Agent')
                            }
                            tooltip={textTooltip(() =>
                              isDefault()
                                ? tr('Remove as default Agent')
                                : tr('Set as default Agent'),
                            )}
                            disabled={busy()}
                            onPress={() => {
                              busy.set(true);
                              error.set('');
                              void props.onSetDefaultResponder!(
                                isDefault() ? null : roomMemberId(member()),
                              )
                                .catch((reason) => {
                                  if (alive)
                                    error.set(
                                      reason instanceof Error ? reason.message : String(reason),
                                    );
                                })
                                .finally(() => {
                                  if (alive) busy.set(false);
                                });
                            }}
                            style={{
                              ...controlStyle(),
                              minHeight: 24,
                              backgroundColor: isDefault() ? stateLayer('selected') : C.raised,
                            }}
                            surface="filled"
                            fill={isDefault() ? stateLayer('selected') : C.raised}
                          >
                            <Icon
                              name="bot"
                              size={13}
                              color={isDefault() ? C.accentText : C.muted}
                            />
                          </Button>
                        );
                      }}
                    </If>
                    <If when={props.guest ? null : member().plan}>
                      {(plan) => (
                        <RoomPlanChecks
                          planId={plan().id}
                          name={memberLabel(member())}
                          onOpen={(id) => {
                            props.onClose();
                            props.onOpenAgent(id);
                          }}
                        />
                      )}
                    </If>
                    <If when={avatarTarget(member()) !== null}>
                      <If when={platform.idiom !== 'terminal'}>
                        <Button
                          accessibilityLabel={tr('Change avatar')}
                          tooltip={textTooltip(() => tr('Change avatar'))}
                          disabled={busy()}
                          onPress={() => {
                            const target = avatarTarget(member());
                            if (target) void uploadAvatar(target);
                          }}
                          style={{ ...controlStyle(), minHeight: 24 }}
                          surface="filled"
                          fill={C.raised}
                        >
                          <Icon name="camera" size={13} color={C.muted} />
                        </Button>
                      </If>
                      <If when={Boolean(member().avatarId)}>
                        <Button
                          accessibilityLabel={tr('Remove avatar')}
                          tooltip={textTooltip(() => tr('Remove avatar'))}
                          disabled={busy()}
                          onPress={() => {
                            const target = avatarTarget(member());
                            if (target) void clearAvatar(target);
                          }}
                          style={{ ...controlStyle(), minHeight: 24 }}
                          surface="filled"
                          fill={C.raised}
                        >
                          <Icon name="trash" size={13} color={C.muted} />
                        </Button>
                      </If>
                    </If>
                    <If when={canRenameMember(member())}>
                      <Button
                        accessibilityLabel={tr('Rename')}
                        tooltip={textTooltip(() => tr('Rename'))}
                        disabled={props.guest ? guestMutationsDisabled() : busy()}
                        onPress={() => startRename(member())}
                        style={{ ...controlStyle(), minHeight: 24 }}
                        surface="filled"
                        fill={C.raised}
                      >
                        <Icon name="edit" size={13} color={C.muted} />
                      </Button>
                    </If>
                    <If when={isOwnGuestAgent(member())}>
                      <Button
                        accessibilityLabel={tr('Change Agent')}
                        tooltip={textTooltip(() => tr('Change Agent'))}
                        disabled={guestMutationsDisabled()}
                        onPress={() => openGuestAgentPicker(member())}
                        style={{ ...controlStyle(), minHeight: 24 }}
                        surface="filled"
                        fill={C.raised}
                      >
                        <Text style={{ ...captionTextStyle, color: C.text }}>{tr('Change')}</Text>
                      </Button>
                      <Button
                        accessibilityLabel={tr('Unbind Agent')}
                        tooltip={textTooltip(() => tr('Unbind Agent'))}
                        disabled={guestMutationsDisabled()}
                        onPress={() => void unbindGuestAgent()}
                        style={{ ...controlStyle(), minHeight: 24 }}
                        surface="filled"
                        fill={C.raised}
                      >
                        <Text style={{ ...captionTextStyle, color: C.danger }}>{tr('Unbind')}</Text>
                      </Button>
                    </If>
                    <If
                      when={!props.guest && guestMember(member().sessionId)?.[1] !== 'guest_agent'}
                    >
                      <Button
                        accessibilityLabel={tr('Remove member')}
                        disabled={busy()}
                        onPress={() =>
                          void changeMember({
                            kind: 'remove',
                            sessionId: member().sessionId,
                            rootId: member().rootId,
                          })
                        }
                        style={{ ...controlStyle(), minHeight: 24 }}
                        surface="filled"
                        fill={C.raised}
                      >
                        <Icon name="close" size={13} color={C.muted} />
                      </Button>
                    </If>
                  </>
                }
              >
                <Input
                  autoFocus
                  accessibilityLabel={tr('Display name')}
                  value={renameDraft()}
                  readonly={busy()}
                  onChange={({ value }) => {
                    renameDraft.set(value);
                    error.set('');
                  }}
                  onSubmit={() => void saveRename(member())}
                  style={{
                    ...inputTextStyle,
                    flex: 1,
                    minWidth: 0,
                    color: C.text,
                    placeholderColor: C.muted,
                    backgroundColor: C.sheet,
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                    borderRadius: inputBorderRadius(),
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                  }}
                  focusStyle={{ borderColor: C.accent }}
                />
                <Button
                  accessibilityLabel={tr('Save')}
                  tooltip={textTooltip(() => tr('Save'))}
                  disabled={
                    busy() || (Boolean(guestMember(member().sessionId)) && !renameDraft().trim())
                  }
                  onPress={() => void saveRename(member())}
                  style={{ ...controlStyle(), minHeight: 24 }}
                  surface="filled"
                  fill={C.raised}
                >
                  <Icon name="check" size={13} color={C.accentText} />
                </Button>
                <Button
                  accessibilityLabel={tr('Cancel')}
                  tooltip={textTooltip(() => tr('Cancel'))}
                  disabled={busy()}
                  onPress={cancelRename}
                  style={{ ...controlStyle(), minHeight: 24 }}
                  surface="filled"
                  fill={C.raised}
                >
                  <Icon name="close" size={13} color={C.muted} />
                </Button>
              </If>
            </View>
          )}
        </Each>

        <If when={canManageGuestAgent() && (pickingGuestAgent() || !ownGuestAgent())}>
          <View style={{ gap: 8, paddingTop: 4, borderTopWidth: 1, borderTopColor: C.lineSoft }}>
            <If
              when={pickingGuestAgent()}
              else={
                <If when={!ownGuestAgent()}>
                  <Button
                    accessibilityLabel={tr('Add my Agent')}
                    disabled={guestMutationsDisabled()}
                    onPress={() => openGuestAgentPicker()}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'center',
                      gap: 6,
                      paddingHorizontal: 12,
                      paddingVertical: 8,
                      borderRadius: radius(8),
                      backgroundColor: C.raised,
                      opacity: guestMutationsDisabled() ? 0.5 : 1,
                    }}
                    surface="filled"
                    fill={C.raised}
                  >
                    <Icon name="plus" size={14} color={C.accentText} />
                    <Text style={{ ...bodyTextStyle, color: C.text }}>{tr('Add my Agent')}</Text>
                  </Button>
                </If>
              }
            >
              <Text style={sectionHeaderTextStyle()}>
                {ownGuestAgent() ? tr('Change Agent') : tr('Add my Agent')}
              </Text>
              <View style={{ gap: 4 }}>
                <If when={guestAgentBaka()}>
                  {(baka) => {
                    const selected = () => selectedGuestSession()?.id === baka().id;
                    return (
                      <Button
                        accessibilityLabel={tr('Local Baka')}
                        selected={selected()}
                        disabled={guestMutationsDisabled()}
                        onPress={() => {
                          selectedGuestSession.set(baka());
                          error.set('');
                        }}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 8,
                          paddingHorizontal: 10,
                          paddingVertical: 7,
                          borderRadius: radius(8),
                          backgroundColor: selected() ? stateLayer('selected') : C.raised,
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('hover') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                      >
                        <Icon
                          name="baka"
                          size={15}
                          color={selected() ? C.accentText : C.secondary}
                        />
                        <Text
                          style={[
                            { ...bodyTextStyle, color: C.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {tr('Local Baka')}
                        </Text>
                        <If when={selected()}>
                          <Icon name="check" size={14} color={C.accentText} />
                        </If>
                      </Button>
                    );
                  }}
                </If>
                <Input
                  accessibilityLabel={tr('Search sessions…')}
                  placeholder={tr('Search sessions…')}
                  value={guestAgentQuery()}
                  readonly={guestMutationsDisabled()}
                  onChange={({ value }) => guestAgentQuery.set(value)}
                  style={{
                    ...inputTextStyle,
                    color: C.text,
                    placeholderColor: C.muted,
                    backgroundColor: C.raised,
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                    borderRadius: inputBorderRadius(),
                    paddingHorizontal: 10,
                    paddingVertical: 7,
                  }}
                  focusStyle={{ borderColor: C.accent }}
                />
                <Each
                  of={guestAgentCandidates().filter((s) => s.id !== guestAgentBaka()?.id)}
                  key={(s) => s.id}
                >
                  {(session) => {
                    const selected = () => selectedGuestSession()?.id === session().id;
                    const label = () => session().title || tr('Untitled conversation');
                    return (
                      <Button
                        accessibilityLabel={label()}
                        accessibilityDescription={session().homeRoomTitle ?? undefined}
                        selected={selected()}
                        disabled={guestMutationsDisabled()}
                        onPress={() => {
                          selectedGuestSession.set({ id: session().id, title: label() });
                          error.set('');
                        }}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 8,
                          paddingHorizontal: 10,
                          paddingVertical: 7,
                          borderRadius: radius(8),
                          backgroundColor: selected() ? stateLayer('selected') : 'transparent',
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('hover') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                      >
                        <Text
                          style={[
                            { ...bodyTextStyle, color: C.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {label()}
                        </Text>
                        <RoomHomeLabel title={() => session().homeRoomTitle} />
                        <If when={selected()}>
                          <Icon name="check" size={14} color={C.accentText} />
                        </If>
                      </Button>
                    );
                  }}
                </Each>
              </View>
              <View style={{ gap: 4 }}>
                <Text style={{ ...captionTextStyle, color: C.secondary }}>
                  {tr('Agent display name')}
                </Text>
                <Input
                  accessibilityLabel={tr('Agent display name')}
                  placeholder={selectedGuestSession()?.title ?? ''}
                  value={guestAgentTitleDraft()}
                  readonly={guestMutationsDisabled()}
                  onChange={({ value }) => {
                    guestAgentTitleDraft.set(value);
                    error.set('');
                  }}
                  onSubmit={() => void saveGuestAgent()}
                  style={{
                    ...inputTextStyle,
                    color: C.text,
                    placeholderColor: C.muted,
                    backgroundColor: C.raised,
                    borderWidth: lineWidth(),
                    borderColor: C.line,
                    borderRadius: inputBorderRadius(),
                    paddingHorizontal: 10,
                    paddingVertical: 7,
                  }}
                  focusStyle={{ borderColor: C.accent }}
                />
              </View>
              <View style={{ flexDirection: 'row', justifyContent: 'flex-end', gap: 8 }}>
                <InteractionAction
                  label={tr('Cancel')}
                  disabled={busy()}
                  onPress={closeGuestAgentPicker}
                />
                <InteractionAction
                  label={tr('Save')}
                  primary
                  disabled={guestMutationsDisabled() || !selectedGuestSession()}
                  onPress={() => void saveGuestAgent()}
                />
              </View>
            </If>
          </View>
        </If>

        <If when={!props.guest}>
          <If when={roles().length > 0}>
            <View style={{ gap: 6, paddingTop: 4, borderTopWidth: 1, borderTopColor: C.lineSoft }}>
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text
                  style={{
                    ...sectionHeaderTextStyle(),
                    flex: 1,
                  }}
                >
                  {tr('Add from role')}
                </Text>
                <Button
                  accessibilityLabel={tr('Use isolated worktree')}
                  onPress={() => useWorktree.set(!useWorktree())}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    paddingHorizontal: 8,
                    paddingVertical: 3,
                    borderRadius: radius(PILL),
                    backgroundColor: useWorktree() ? stateLayer('selected') : 'transparent',
                    borderWidth: lineWidth(),
                    borderColor: useWorktree() ? C.accent : C.line,
                  }}
                >
                  <Icon name="gitBranch" size={12} color={useWorktree() ? C.accentText : C.muted} />
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: useWorktree() ? C.accentText : C.muted,
                    }}
                  >
                    {tr('Use isolated worktree')}
                  </Text>
                </Button>
              </View>
              <Text style={{ ...captionTextStyle, color: C.muted }}>
                {tr('Creates a new agent with its own context')}
              </Text>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <Each of={roles()} key={(role) => `${role.location}:${role.slug}`}>
                  {(role) => {
                    const unavailable = () => roleUnavailableReason(role());
                    const disabled = () => busy() || unavailable() !== null;
                    const tip = () => {
                      const reason = unavailable();
                      if (reason) return `${role().name} · ${reason}`;
                      const parts = [
                        role().backendDisplay
                          ? [role().backendDisplay!.label, role().backendDisplay!.hostName]
                              .filter(Boolean)
                              .join(' · ')
                          : tr('Follow default'),
                        role().permissions === 'inherit'
                          ? tr('This agent will run with full access.')
                          : roomRoleAccess(role().permissions),
                        role().workspace === 'worktree' ? tr('Worktree') : null,
                      ].filter(Boolean);
                      return parts.join(' · ');
                    };
                    return (
                      <Button
                        accessibilityLabel={
                          role().name + ' · ' + roomRoleAccess(role().permissions)
                        }
                        tooltip={textTooltip(tip)}
                        disabled={disabled()}
                        onPress={() => void spawnRole(role())}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 5,
                          paddingHorizontal: 10,
                          paddingVertical: 6,
                          borderRadius: radius(PILL),
                          backgroundColor: C.raised,
                          opacity: unavailable() ? 0.5 : 1,
                        }}
                        surface="filled"
                        fill={C.raised}
                      >
                        <Icon
                          name="plus"
                          size={12}
                          color={unavailable() ? C.muted : C.accentText}
                        />
                        <Text style={{ ...captionTextStyle, color: C.text }}>{role().name}</Text>
                        <Text style={{ ...captionTextStyle, color: C.secondary }}>
                          {roomRoleAccess(role().permissions)}
                        </Text>
                      </Button>
                    );
                  }}
                </Each>
              </View>
            </View>
          </If>
          <View style={{ gap: 6, paddingTop: 4, borderTopWidth: 1, borderTopColor: C.lineSoft }}>
            <Text style={sectionHeaderTextStyle()}>{tr('Add existing conversation')}</Text>
            <Text style={{ ...captionTextStyle, color: C.muted }}>
              {tr('Shares context with that conversation')}
            </Text>
            <If when={remoteRoots().length > 0}>
              <View style={{ flexDirection: 'row', flexWrap: 'wrap', gap: 6 }}>
                <Each
                  of={[null, ...remoteRoots().map((root) => root.rootId)]}
                  key={(id) => id ?? ''}
                >
                  {(id) => {
                    const label = () =>
                      id()
                        ? roomRootLabel(roots(), id()!)
                        : roomRootLabel(roots(), props.directory!.rootId());
                    return (
                      <Button
                        accessibilityLabel={label()}
                        disabled={busy()}
                        onPress={() => {
                          error.set('');
                          candidateRoot.set(id());
                        }}
                        style={{
                          ...controlStyle(),
                          backgroundColor:
                            selectedRoot() === id() ? stateLayer('selected') : 'transparent',
                        }}
                      >
                        <Text
                          style={{
                            ...captionTextStyle,
                            color: selectedRoot() === id() ? C.accentText : C.text,
                          }}
                        >
                          {label()}
                        </Text>
                      </Button>
                    );
                  }}
                </Each>
              </View>
            </If>
            <Input
              accessibilityLabel={tr('Search sessions…')}
              placeholder={tr('Search sessions…')}
              value={query()}
              onChange={({ value }) => {
                error.set('');
                query.set(value);
              }}
              style={{
                ...inputTextStyle,
                color: C.text,
                backgroundColor: C.raised,
                borderWidth: lineWidth(),
                borderColor: C.line,
                borderRadius: inputBorderRadius(),
                padding: 8,
              }}
              focusStyle={{ borderColor: C.accent }}
            />
            <Each
              of={addableSessions()}
              key={({ session, rootId }) => roomSessionId(session.id, rootId)}
            >
              {(candidate) => {
                const label = () => {
                  const { session, rootId } = candidate();
                  return rootId
                    ? session.title + ' · ' + roomRootLabel(roots(), rootId)
                    : session.title;
                };
                return (
                  <Button
                    accessibilityLabel={label()}
                    accessibilityDescription={candidate().session.homeRoomTitle ?? undefined}
                    disabled={busy()}
                    onPress={() => void changeMember({ kind: 'add', ...candidate() })}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      paddingHorizontal: 8,
                      paddingVertical: 6,
                      borderRadius: radius(8),
                    }}
                  >
                    <Icon name="plus" size={13} color={C.accentText} />
                    <Text
                      style={[{ ...bodyTextStyle, color: C.text, flex: 1 }, { numberOfLines: 1 }]}
                    >
                      {label()}
                    </Text>
                    <RoomHomeLabel title={() => candidate().session.homeRoomTitle} />
                  </Button>
                );
              }}
            </Each>
          </View>
        </If>
      </Scroll>
      <If when={Boolean(error())}>
        <Text style={{ ...captionTextStyle, color: C.danger }}>{error()}</Text>
      </If>
    </ModalDialog>
  );
}

export type RoomInspectorTab = 'members' | 'pinned' | 'connection' | 'scheduled';

/** Collapsible desktop right inspector pane for Room members, pinned messages, and connection info. */
export function RoomInspectorPane(props: {
  guest?: boolean;
  hostName?: string;
  link?: () => RoomLink | null;
  reconnecting?: () => boolean;
  tab?: () => RoomInspectorTab;
  onSelectTab?: (tab: RoomInspectorTab) => void;
  sessionId: string;
  host: Host;
  members(): readonly AgentRoomMember[];
  pinned(): readonly AgentRoomMessage[];
  inspecting(): string | null;
  name(id: string): string;
  onOpenAgent(id: string): void;
  onOpenMembers(): void;
  onJump(messageId: string): void;
  onUnpin(messageId: string): void;
  scheduled?: () => readonly AgentScheduledSummary[];
  scheduledCount?: () => number;
  scheduledLoading?: () => boolean;
  scheduledError?: () => string;
  onRetrySchedules?: () => void;
  onNewSchedule?: () => void;
  onEditSchedule?: (taskId: string) => void;
}) {
  const seat = RoomSeats();
  const localTab = signal<RoomInspectorTab>('members');
  const tab = () => props.tab?.() ?? localTab();
  const selectTab = (next: RoomInspectorTab) => {
    if (props.onSelectTab) props.onSelectTab(next);
    else localTab.set(next);
  };
  const inspectorTab = (id: RoomInspectorTab, label: () => string) => (
    <ViewSegment
      label={label()}
      selected={tab() === id}
      onPress={() => selectTab(id)}
      style={{ height: 26, paddingHorizontal: 8, borderRadius: radius(6) }}
      textStyle={{
        ...captionTextStyle,
        fontWeight: tab() === id ? fontWeights.medium : fontWeights.regular,
        color: tab() === id ? C.text : C.muted,
      }}
    />
  );
  const activeMembers = () => props.members().filter((m) => !m.unavailable && !m.archived);
  const humanMembers = () => activeMembers().filter(isHumanRoomMember);
  const agentMembers = () => activeMembers().filter((m) => !isHumanRoomMember(m));
  const guestLink = () => (props.guest ? (props.link?.() ?? null) : null);

  const sharedRoomsLabel = (member: AgentRoomMember) =>
    tr('{count, plural, one {Also in # room} other {Also in # rooms}}', {
      count: member.sharedRooms!.length,
    });
  const sharedRoomsTip = (member: AgentRoomMember) =>
    member.sharedRooms!.map((r) => r.title).join(', ');

  const memberStatusText = (member: AgentRoomMember) => {
    if (member.activity === 'waiting' || (member.pendingInteractions ?? 0) > 0) {
      return tr('Delivery waiting');
    }
    if (member.activity === 'working') {
      return tr('Delivery working');
    }
    if (!isHumanRoomMember(member))
      return (
        [lastCheckText(member), member.roleName, member.backendLabel].filter(Boolean).join(' · ') ||
        null
      );
    return null;
  };

  const renderMemberRow = (member: () => AgentRoomMember) => {
    const id = () => roomMemberId(member());
    const label = () => props.name(id());
    const isHuman = () => isHumanRoomMember(member());
    const isWorking = () => member().activity === 'working';
    const isWaiting = () =>
      member().activity === 'waiting' || (member().pendingInteractions ?? 0) > 0;
    const isInspected = () => {
      const open = props.inspecting();
      return !isHuman() && open !== null && seat(open) === roomSeatId(member());
    };
    const status = () => memberStatusText(member());
    const showsChecks = () => !props.guest && Boolean(member().plan);
    const content = (
      <>
        <View style={{ position: 'relative' }}>
          <RoomAvatar
            id={id}
            name={label}
            size={24}
            fontSize={fontSizes.micro}
            sessionId={props.sessionId}
            avatarId={() => member().avatarId}
          />
          <If when={isWorking() || isWaiting()}>
            <View
              accessibilityElementsHidden
              style={{
                position: 'absolute',
                right: -1,
                bottom: -1,
                width: 8,
                height: 8,
                borderRadius: 4,
                backgroundColor: isWaiting() ? C.warning : C.accent,
                borderWidth: 1.5,
                borderColor: C.background,
              }}
            />
          </If>
        </View>
        <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
          <Text
            style={[
              {
                fontSize: fontSizes.secondary,
                fontWeight: isInspected() ? fontWeights.medium : fontWeights.regular,
                color: isInspected() ? C.accentText : C.text,
              },
              { numberOfLines: 1 },
            ]}
          >
            {label()}
          </Text>
          <If when={Boolean(status())}>
            <Text
              style={[
                {
                  fontSize: fontSizes.caption,
                  color: isWaiting() ? C.warning : isWorking() ? C.accentText : C.muted,
                },
                { numberOfLines: 1 },
              ]}
            >
              {status()!}
            </Text>
          </If>
          <If when={!isHuman() && (member().sharedRooms?.length ?? 0) > 0}>
            <Text style={[{ fontSize: fontSizes.caption, color: C.muted }, { numberOfLines: 1 }]}>
              {sharedRoomsLabel(member())}
            </Text>
          </If>
        </View>
      </>
    );
    const rowStyle = {
      flexDirection: 'row' as const,
      alignItems: 'center' as const,
      gap: 10,
      paddingHorizontal: 8,
      paddingVertical: 6,
      borderRadius: radius(6),
      backgroundColor: isInspected() ? stateLayer('selected') : 'transparent',
    };
    return (
      <If when={!isHuman()} else={<View style={rowStyle}>{content}</View>}>
        <View style={{ position: 'relative' }}>
          <Button
            accessibilityLabel={label()}
            tooltip={textTooltip(() =>
              !isHuman() && (member().sharedRooms?.length ?? 0) > 0
                ? sharedRoomsTip(member())
                : undefined,
            )}
            selected={isInspected()}
            onPress={() => props.onOpenAgent(id())}
            style={{ ...rowStyle, paddingRight: showsChecks() ? 36 : 8 }}
            focusStyle={quietFocusStyle()}
          >
            {content}
          </Button>
          <If when={props.guest ? null : member().plan}>
            {(plan) => (
              <View
                style={{
                  position: 'absolute',
                  right: 6,
                  top: 0,
                  bottom: 0,
                  justifyContent: 'center',
                }}
              >
                <RoomPlanChecks
                  planId={plan().id}
                  name={label()}
                  inspecting={props.inspecting}
                  onOpen={props.onOpenAgent}
                />
              </View>
            )}
          </If>
        </View>
      </If>
    );
  };

  return (
    <View
      style={{
        width: 264,
        flexShrink: 0,
        borderLeftWidth: lineWidth(),
        borderLeftColor: C.lineSoft,
        backgroundColor: C.background,
        flexDirection: 'column',
      }}
    >
      <Tabs
        orientation="horizontal"
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          paddingHorizontal: 10,
          paddingVertical: 8,
          borderBottomWidth: lineWidth(),
          borderBottomColor: C.lineSoft,
        }}
        indicatorStyle={{
          top: 8,
          bottom: 8,
          borderRadius: radius(6),
          backgroundColor: stateLayer('selected'),
        }}
      >
        {inspectorTab('members', () => tr('Members'))}
        {inspectorTab('pinned', () =>
          props.pinned().length > 0 ? `${tr('Pinned')} (${props.pinned().length})` : tr('Pinned'),
        )}
        <If when={!props.guest && Boolean(props.scheduled)}>
          {inspectorTab('scheduled', () => {
            const count = props.scheduledCount?.() ?? 0;
            return count > 0 ? `${tr('Scheduled')} (${count})` : tr('Scheduled');
          })}
        </If>
        <If when={Boolean(props.guest)}>{inspectorTab('connection', () => tr('Connection'))}</If>
      </Tabs>

      <Scroll style={{ flex: 1, minHeight: 0 }} contentStyle={{ padding: 10, gap: 14 }}>
        <If when={tab() === 'members'}>
          <If when={humanMembers().length > 0}>
            <View style={{ gap: 2 }}>
              <Text style={{ ...sectionHeaderTextStyle(), paddingHorizontal: 8, paddingBottom: 4 }}>
                {`${tr('Members')} · ${humanMembers().length}`}
              </Text>
              <Each of={humanMembers()} key={roomSeatId}>
                {(member) => renderMemberRow(member)}
              </Each>
            </View>
          </If>
          <If when={agentMembers().length > 0}>
            <View style={{ gap: 2 }}>
              <Text style={{ ...sectionHeaderTextStyle(), paddingHorizontal: 8, paddingBottom: 4 }}>
                {`${tr('Agent')} · ${agentMembers().length}`}
              </Text>
              <Each of={agentMembers()} key={roomSeatId}>
                {(member) => renderMemberRow(member)}
              </Each>
            </View>
          </If>
          <Button
            accessibilityLabel={tr('Room members')}
            onPress={props.onOpenMembers}
            style={{
              ...controlStyle(),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 6,
              marginTop: 4,
              borderWidth: lineWidth(),
              borderColor: C.line,
            }}
            focusStyle={quietFocusStyle()}
          >
            <If when={!props.guest}>
              <Icon name="plus" size={12} color={C.secondary} />
            </If>
            <Text style={{ ...captionTextStyle, color: C.secondary }}>
              {props.guest ? tr('Room members') : tr('Invite')}
            </Text>
          </Button>
        </If>

        <If when={tab() === 'pinned'}>
          <If
            when={props.pinned().length > 0}
            else={
              <Text
                style={{
                  ...captionTextStyle,
                  color: C.muted,
                  paddingHorizontal: 8,
                  paddingVertical: 16,
                }}
              >
                {tr('{count} pinned', { count: 0 })}
              </Text>
            }
          >
            <View style={{ gap: 6 }}>
              <Each of={props.pinned()} key={(m) => m.id}>
                {(msg) => (
                  <View style={{ flexDirection: 'row', alignItems: 'flex-start', gap: 4 }}>
                    <Button
                      accessibilityLabel={
                        formatRoomPreviewText(msg().content.text) || tr('View replied message')
                      }
                      onPress={() => props.onJump(msg().id)}
                      style={{
                        flex: 1,
                        paddingHorizontal: 8,
                        paddingVertical: 6,
                        borderRadius: radius(6),
                      }}
                      focusStyle={quietFocusStyle()}
                    >
                      <Text
                        style={[{ ...captionTextStyle, color: C.secondary }, { numberOfLines: 3 }]}
                      >
                        {formatRoomPreviewText(msg().content.text)}
                      </Text>
                    </Button>
                    <If when={!props.guest}>
                      <Button
                        accessibilityLabel={tr('Unpin message')}
                        onPress={() => props.onUnpin(msg().id)}
                        style={{
                          width: 24,
                          height: 24,
                          borderRadius: radius(6),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        focusStyle={quietFocusStyle()}
                      >
                        <Icon name="close" size={11} color={C.muted} />
                      </Button>
                    </If>
                  </View>
                )}
              </Each>
            </View>
          </If>
        </If>

        <If when={tab() === 'connection' && Boolean(props.guest)}>
          <View style={{ gap: 10, paddingHorizontal: 4 }}>
            <If when={Boolean(props.hostName)}>
              <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
                <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Host')}</Text>
                <Text
                  style={[
                    { ...captionTextStyle, color: C.text, flexShrink: 1 },
                    { numberOfLines: 1 },
                  ]}
                >
                  {props.hostName!}
                </Text>
              </View>
            </If>
            <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
              <Text style={{ ...captionTextStyle, color: C.muted }}>{tr('Connection')}</Text>
              <If
                when={guestLink()}
                else={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: C.warning,
                      }}
                    />
                    <Text style={{ ...captionTextStyle, color: C.text }}>
                      {props.reconnecting?.() ? tr('Reconnecting…') : tr('Connecting…')}
                    </Text>
                  </View>
                }
              >
                {(link) => (
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: roomLinkTone(link()),
                      }}
                    />
                    <Text style={{ ...captionTextStyle, color: C.text }}>
                      {roomLinkLabel(link())}
                    </Text>
                  </View>
                )}
              </If>
            </View>
          </View>
        </If>

        <If when={tab() === 'scheduled' && !props.guest && Boolean(props.scheduled)}>
          <RoomScheduledPanel
            host={props.host}
            tasks={() => props.scheduled?.() ?? []}
            loading={() => props.scheduledLoading?.() ?? false}
            error={() => props.scheduledError?.() ?? ''}
            onRetry={() => props.onRetrySchedules?.()}
            onNew={() => props.onNewSchedule?.()}
            onEdit={(taskId) => props.onEditSchedule?.(taskId)}
          />
        </If>
      </Scroll>
    </View>
  );
}
