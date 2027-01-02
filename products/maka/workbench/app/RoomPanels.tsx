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
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
} from 'nsh';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  Menu,
  MenuItem,
  PILL,
  Popover,
  SearchClearButton,
  Tab,
  Tabs,
  Tooltip,
  darkBackground,
  layeredColor,
  resolveControlStyle,
  resolveFocusRingStyle,
  resolveInputBorderRadius,
  resolveOpaqueLayer,
  resolveReadableToneAcross,
  resolveSectionHeaderStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { WorkbenchInput as Input } from './WorkbenchInput';
import type {
  AgentCreated,
  AgentRoomDeliveryState,
  AgentRoomMember,
  AgentRoomMessage,
  AgentScheduledSummary,
  AgentSession,
} from '../../../../packages/plugin-sdk/src/index.js';
import type {
  RoomAgentPicker,
  RoomDirectory,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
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
import { InlineCallout } from './Feedback';
import { DialogClose, DialogFooter, DialogHeader, ModalDialog } from './ModalDialog';
import { SettingsSwitchControl } from './SettingsPage';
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
  roomOwnerLabel,
  roomRootLabel,
  roomSeatId,
  roomSessionId,
  roomResult,
  roomStoppableDeliveries,
  roomStoppingDeliveries,
} from './roomMessage';
import { useBreathingStyle } from './roomMotion';
const filledStateStyles = (t: ResolvedTheme, fill: string) => {
  const opaque = resolveOpaqueLayer(fill, t.surfaces.panel.background);
  return {
    hoverStyle: {
      backgroundColor: layeredColor(opaque, t.colors.text, 'hover', t.dark, t.highContrast),
    },
    activeStyle: {
      backgroundColor: layeredColor(opaque, t.colors.text, 'press', t.dark, t.highContrast),
    },
  };
};
const bodyStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : 20,
});
const captionStyleOf = (t: ResolvedTheme) => ({
  fontSize: FONT_SIZES.secondary,
  lineHeight: t.terminal ? 16 : 20,
});
const inputStyleOf = (t: ResolvedTheme, touch: boolean) => ({
  fontSize: touch ? 16 : FONT_SIZES.body,
  lineHeight: t.terminal ? 16 : touch ? 22 : 20,
});
const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const renderTip = (get: () => string | undefined) => {
  const value = get();
  return value ? <Tooltip content={value} /> : undefined;
};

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
  const theme = () => useResolvedTheme();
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
          borderColor: theme().colors.accent,
          pointerEvents: 'none',
        },
        pulse,
      ]}
    />
  );
}

/** Only mounted while a member is waiting on human approval, keeping idle rooms at 0fps. */
function BreathingWaitingDot() {
  const theme = () => useResolvedTheme();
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
          backgroundColor: theme().colors.warning,
          borderWidth: 1.5,
          borderColor: theme().colors.background,
          pointerEvents: 'none',
        },
        pulse,
      ]}
    />
  );
}

/** Single-line header controls: overlapping member avatars, overlay Pins & Search popovers, and actions menu. */
function roomLinkTone(link: RoomLink, t: ResolvedTheme) {
  if (link.rttMs <= 100) return t.colors.success;
  if (link.rttMs <= 250) return t.colors.warning;
  return t.colors.danger;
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
  const theme = () => useResolvedTheme();
  const pinnedOpen = signal(false);
  const searchOpen = signal(false);
  const seat = RoomSeats();
  const avatarGroupHovered = signal(false);
  const hoveredAvatarIndex = signal<number | null>(null);
  const activeMembers = () => props.members().filter((m) => !m.unavailable && !m.archived);
  const shownMembers = () => activeMembers().slice(0, 5);
  const narrow = () => !theme().terminal && windowSize().width < 520;
  const touch = isTouchIdiom();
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
          tooltip={renderTip(() =>
            tr('Return to {space}', { space: props.returnToSpaceLabel?.() ?? '' }),
          )}
          onPress={() => props.onReturnToSpace?.()}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: 26,
            minHeight: 26,
            paddingHorizontal: 8,
            paddingVertical: 0,
            marginRight: 4,
            borderRadius: resolveThemeNominalRadius(theme(), 6),
            backgroundColor: theme().surfaces.panel.states.selected,
            borderWidth: theme().geometry.lineWidth,
            borderColor: theme().colors.accent,
          }}
          emphasis="bare"
          {...filledStateStyles(theme(), theme().surfaces.panel.states.selected)}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="mosaic" size={12} color={theme().colors.accentText} />
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: theme().colors.accentText,
              fontWeight: FONT_WEIGHTS.medium,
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
          tooltip={renderTip(() => tr('Room spaces'))}
          onPress={() => props.onOpenSpaces?.()}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 5,
            height: 26,
            minHeight: 26,
            paddingHorizontal: 8,
            paddingVertical: 0,
            marginRight: 4,
            borderRadius: resolveThemeNominalRadius(theme(), 6),
            backgroundColor: props.spacePluginActive?.()
              ? theme().surfaces.panel.states.selected
              : theme().colors.surface,
            borderWidth: theme().geometry.lineWidth,
            borderColor: props.spacePluginActive?.()
              ? theme().colors.accent
              : theme().colors.lineSoft,
          }}
          emphasis="bare"
          {...filledStateStyles(
            theme(),
            props.spacePluginActive?.()
              ? theme().surfaces.panel.states.selected
              : theme().colors.surface,
          )}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon
            name={props.spacePluginActive?.() ? 'mosaic' : 'conversation'}
            size={12}
            color={
              props.spacePluginActive?.() ? theme().colors.accentText : theme().colors.secondary
            }
          />
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: props.spacePluginActive?.() ? theme().colors.accentText : theme().colors.text,
              fontWeight: props.spacePluginActive?.() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
            }}
          >
            {props.spaceLabel?.() ?? tr('Chat')}
          </Text>
        </Button>
      </If>
      <If when={guestLink()}>
        {(link) => (
          <Button
            emphasis="quiet"
            accessibilityLabel={
              props.hostName
                ? `${props.hostName} · ${roomLinkLabel(link())}`
                : roomLinkLabel(link())
            }
            tooltip={renderTip(() =>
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
              minHeight: 26,
              paddingHorizontal: 7,
              paddingVertical: 0,
              marginRight: 2,
              borderRadius: resolveThemeNominalRadius(theme(), 6),
              backgroundColor: connectionOpen()
                ? theme().surfaces.panel.states.selected
                : 'transparent',
            }}
            hoverStyle={
              connectionOpen()
                ? { backgroundColor: theme().surfaces.panel.states.selected }
                : { backgroundColor: theme().surfaces.panel.states.hover }
            }
            activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <View
              accessibilityElementsHidden
              style={{
                width: 6,
                height: 6,
                borderRadius: 3,
                backgroundColor: roomLinkTone(link(), theme()),
              }}
            />
            <Text
              style={{
                ...captionStyleOf(theme()),
                color: connectionOpen() ? theme().colors.text : theme().colors.muted,
              }}
            >
              {narrow() ? formatRoomLatency(link().rttMs) : roomLinkLabel(link())}
            </Text>
          </Button>
        )}
      </If>
      <If when={Boolean(props.guest && !guestLink() && props.reconnecting?.())}>
        <Button
          emphasis="quiet"
          accessibilityLabel={tr('Reconnecting…')}
          tooltip={renderTip(() => props.hostName ?? tr('Reconnecting…'))}
          selected={connectionOpen()}
          onPress={props.onOpenConnection ?? props.onToggleInspector ?? props.onOpenMembers}
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
            height: 26,
            minHeight: 26,
            paddingHorizontal: 7,
            paddingVertical: 0,
            marginRight: 2,
            borderRadius: resolveThemeNominalRadius(theme(), 6),
            backgroundColor: connectionOpen()
              ? theme().surfaces.panel.states.selected
              : 'transparent',
          }}
          hoverStyle={
            connectionOpen()
              ? { backgroundColor: theme().surfaces.panel.states.selected }
              : { backgroundColor: theme().surfaces.panel.states.hover }
          }
          activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <View
            accessibilityElementsHidden
            style={{
              width: 6,
              height: 6,
              borderRadius: 3,
              backgroundColor: theme().colors.warning,
            }}
          />
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: connectionOpen() ? theme().colors.text : theme().colors.secondary,
            }}
          >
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
                const animateHover = () => !theme().terminal && !reduceMotion();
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
                  const dur = hovered ? theme().motion.hoverIn : theme().motion.hoverOut;
                  const ease = hovered ? theme().motion.ease : theme().motion.easePop;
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
                      emphasis="bare"
                      accessibilityLabel={title()}
                      tooltip={renderTip(tip)}
                      selected={isInspected()}
                      onPress={() => props.onOpenAgent(roomMemberId(member()))}
                      style={{
                        borderRadius: 11,
                        borderWidth: 2,
                        borderColor: isInspected()
                          ? theme().colors.accent
                          : theme().colors.background,
                        overflow: 'hidden',
                      }}
                      hoverStyle={{ borderColor: theme().colors.accent }}
                      activeStyle={{ borderColor: theme().colors.accent, opacity: 0.85 }}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <RoomAvatar
                        id={() => roomMemberId(member())}
                        name={title}
                        size={18}
                        fontSize={FONT_SIZES.micro}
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
              emphasis="bare"
              accessibilityLabel={tr('Room members')}
              tooltip={renderTip(() => tr('Room members'))}
              onPress={props.onOpenMembers}
              style={{
                marginLeft: shownMembers().length > 0 ? -4 : 0,
                zIndex: 7,
                minWidth: 22,
                minHeight: 22,
                height: 22,
                paddingHorizontal: overflowCount() > 0 ? 5 : 0,
                paddingVertical: 0,
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                backgroundColor: theme().colors.surface,
                borderWidth: 1.5,
                borderColor: theme().colors.background,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              {...filledStateStyles(theme(), theme().colors.surface)}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <If
                when={overflowCount() > 0}
                else={<Icon name="plus" size={11} color={theme().colors.secondary} />}
              >
                <Text
                  style={{
                    fontSize: FONT_SIZES.micro,
                    fontWeight: FONT_WEIGHTS.semibold,
                    color: theme().colors.secondary,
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
          tooltip={renderTip(() => tr('Room members'))}
          onPress={props.onOpenMembers}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: headerBtnSize(),
            height: headerBtnSize(),
            paddingHorizontal: 8,
            paddingVertical: 0,
            borderRadius: resolveThemeNominalRadius(theme(), PILL),
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            backgroundColor: theme().colors.surface,
          }}
          emphasis="bare"
          {...filledStateStyles(theme(), theme().colors.surface)}
          focusStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="rooms" size={13} color={theme().colors.secondary} />
          <Text
            style={{
              ...captionStyleOf(theme()),
              color: theme().colors.secondary,
              fontWeight: FONT_WEIGHTS.medium,
            }}
          >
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
          popupStyle={{ width: 340, maxHeight: 360, padding: 12, gap: 8 }}
          trigger={
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Pinned messages')}
              tooltip={renderTip(() => tr('Pinned messages'))}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
                position: 'relative',
                backgroundColor: pinnedOpen()
                  ? theme().surfaces.panel.states.selected
                  : 'transparent',
              }}
            >
              <Icon
                name="pin"
                size={13}
                color={pinnedOpen() ? theme().colors.accentText : theme().colors.muted}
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
                  backgroundColor: theme().colors.accent,
                }}
              />
            </Button>
          }
        >
          <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
            <Icon name="pin" size={12} color={theme().colors.accentText} />
            <Text
              style={{
                ...resolveSectionHeaderStyle(theme()),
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
                    emphasis="quiet"
                    accessibilityLabel={
                      formatRoomPreviewText(msg().content.text) || tr('View replied message')
                    }
                    onPress={() => {
                      pinnedOpen.set(false);
                      props.onJump(msg().id);
                    }}
                    style={{
                      flex: 1,
                      justifyContent: 'flex-start',
                      borderLeftWidth: 2,
                      borderLeftColor: theme().colors.accent,
                      paddingLeft: 8,
                      paddingRight: 4,
                      paddingVertical: 4,
                      borderRadius: resolveThemeNominalRadius(theme(), 4),
                    }}
                  >
                    <Text
                      style={[
                        { ...captionStyleOf(theme()), color: theme().colors.text },
                        { numberOfLines: 2 },
                      ]}
                    >
                      {formatRoomPreviewText(msg().content.text)}
                    </Text>
                  </Button>
                  <If when={!props.guest}>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={tr('Unpin message')}
                      onPress={() => props.onUnpin(msg().id)}
                      style={{
                        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                        minHeight: 22,
                        height: 22,
                        width: 22,
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                        alignItems: 'center',
                        justifyContent: 'center',
                      }}
                    >
                      <Icon name="close" size={11} color={theme().colors.muted} />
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
          popupStyle={{ width: 340, maxHeight: 380, padding: 12, gap: 8 }}
          trigger={
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Search messages')}
              tooltip={renderTip(() => tr('Search messages'))}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
                backgroundColor: searchOpen()
                  ? theme().surfaces.panel.states.selected
                  : 'transparent',
              }}
            >
              <Icon
                name="search"
                size={13}
                color={searchOpen() ? theme().colors.accentText : theme().colors.muted}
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
          emphasis="quiet"
          pressScale="icon"
          accessibilityLabel={tr('Inspector sections')}
          tooltip={renderTip(() => tr('Inspector sections'))}
          selected={Boolean(props.inspectorOpen?.())}
          onPress={() => props.onToggleInspector?.()}
          style={{
            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
            minHeight: headerBtnSize(),
            height: headerBtnSize(),
            width: headerBtnSize(),
            paddingHorizontal: 0,
            paddingVertical: 0,
            alignItems: 'center',
            justifyContent: 'center',
            backgroundColor: props.inspectorOpen?.()
              ? theme().surfaces.panel.states.selected
              : 'transparent',
          }}
        >
          <Icon
            name="panelRight"
            size={14}
            color={props.inspectorOpen?.() ? theme().colors.text : theme().colors.muted}
          />
        </Button>
      </If>
      <If when={Boolean(props.menuItems)}>
        <Menu
          align="end"
          offset={4}
          margin={8}
          popupStyle={{}}
          trigger={
            <Button
              emphasis="quiet"
              accessibilityLabel={tr('Room actions')}
              style={{
                ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                minHeight: headerBtnSize(),
                height: headerBtnSize(),
                width: headerBtnSize(),
                paddingHorizontal: 0,
                paddingVertical: 0,
                alignItems: 'center',
                justifyContent: 'center',
              }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <Icon name="more" size={14} color={theme().colors.muted} />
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
  const theme = () => useResolvedTheme();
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
          borderRadius: resolveInputBorderRadius(theme()),
          borderWidth: theme().geometry.lineWidth,
          borderColor: theme().colors.line,
          backgroundColor: theme().colors.background,
        }}
      >
        <Icon name="search" size={13} color={theme().colors.muted} />
        <Input
          autoFocus={!theme().terminal && !isTouchIdiom()}
          accessibilityLabel={tr('Search messages')}
          placeholder={tr('rooms.search_messages')}
          value={query()}
          onChange={({ value }) => query.set(value)}
          style={{
            ...captionStyleOf(theme()),
            color: theme().colors.text,
            placeholderColor: theme().colors.muted,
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
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.danger }}>
          {(() => {
            const state = searchState();
            return state.kind === 'error' ? state.message : '';
          })()}
        </Text>
      </If>
      <If when={searchState().kind === 'empty'}>
        <Text
          style={{ ...captionStyleOf(theme()), color: theme().colors.muted, paddingHorizontal: 4 }}
        >
          {tr('No matching messages')}
        </Text>
      </If>
      <If when={searchState().kind === 'results'}>
        <View style={{ gap: 4 }}>
          <Each of={visibleResults()} key={(m) => m.message.id}>
            {(match) => (
              <Button
                emphasis="quiet"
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
                  borderRadius: resolveThemeNominalRadius(theme(), 6),
                }}
              >
                <Text
                  style={{
                    ...captionStyleOf(theme()),
                    fontWeight: FONT_WEIGHTS.medium,
                    color: theme().colors.secondary,
                  }}
                >
                  {roomAuthorName(match().message, props.name)}
                </Text>
                <Text
                  style={[
                    { ...captionStyleOf(theme()), color: theme().colors.text, flex: 1 },
                    { numberOfLines: 1 },
                  ]}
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
  const theme = () => useResolvedTheme();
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
            const color = () =>
              st().kind === 'waiting' ? theme().colors.warning : theme().colors.danger;
            return (
              <Button
                emphasis="quiet"
                accessibilityLabel={targetName() + ': ' + label()}
                onPress={() => props.onOpenAgent(st().sessionId)}
                style={{
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 5,
                  paddingHorizontal: 8,
                  paddingVertical: 3,
                  borderRadius: resolveThemeNominalRadius(theme(), PILL),
                  backgroundColor: color() + '16',
                }}
                hoverStyle={{ backgroundColor: color() + '24' }}
                activeStyle={{ backgroundColor: color() + '34' }}
                focusStyle={resolveFocusRingStyle(theme())}
              >
                <View
                  style={{
                    width: 6,
                    height: 6,
                    borderRadius: 3,
                    backgroundColor: color(),
                  }}
                />
                <Text style={{ fontSize: FONT_SIZES.small, color: color() }}>
                  {'@' + targetName() + ' · ' + label()}
                </Text>
              </Button>
            );
          }}
        </Each>
        <Each of={stopped()} key={(s) => s.sessionId + ':stopped'}>
          {(st) => (
            <Button
              emphasis="quiet"
              accessibilityLabel={props.name(st().sessionId) + ': ' + tr('Stopped')}
              onPress={() => props.onOpenAgent(st().sessionId)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                paddingHorizontal: 8,
                paddingVertical: 3,
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                backgroundColor: theme().colors.muted + '14',
              }}
              hoverStyle={{ backgroundColor: theme().colors.muted + '22' }}
              activeStyle={{ backgroundColor: theme().colors.muted + '30' }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <View
                style={{
                  width: 6,
                  height: 6,
                  borderRadius: 3,
                  backgroundColor: theme().colors.muted,
                }}
              />
              <Text style={{ fontSize: FONT_SIZES.small, color: theme().colors.muted }}>
                {'@' + props.name(st().sessionId) + ' · ' + tr('Stopped')}
              </Text>
            </Button>
          )}
        </Each>
        <Each of={stoppingDeliveries()} key={(s) => s.sessionId + ':stopping'}>
          {(st) => (
            <Button
              emphasis="quiet"
              accessibilityLabel={props.name(st().sessionId) + ': ' + tr('Stopping…')}
              onPress={() => props.onOpenAgent(st().sessionId)}
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                gap: 5,
                paddingHorizontal: 8,
                paddingVertical: 3,
                borderRadius: resolveThemeNominalRadius(theme(), PILL),
                backgroundColor: theme().colors.muted + '14',
              }}
              hoverStyle={{ backgroundColor: theme().colors.muted + '22' }}
              activeStyle={{ backgroundColor: theme().colors.muted + '30' }}
              focusStyle={resolveFocusRingStyle(theme())}
            >
              <LoadingIndicator size={10} color={theme().colors.muted} label={tr('Stopping…')} />
              <Text style={{ fontSize: FONT_SIZES.small, color: theme().colors.muted }}>
                {'@' + props.name(st().sessionId) + ' · ' + tr('Stopping…')}
              </Text>
            </Button>
          )}
        </Each>
        <If when={stoppable().length > 0}>
          <Button
            emphasis="quiet"
            accessibilityLabel={props.stopping ? tr('Stopping…') : tr('Stop')}
            disabled={props.stopping}
            tooltip={renderTip(() => stopTargets())}
            onPress={() => props.onStop?.()}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 4,
              paddingHorizontal: 8,
              paddingVertical: 3,
              borderRadius: resolveThemeNominalRadius(theme(), PILL),
              backgroundColor: props.stopping
                ? theme().colors.muted + '14'
                : theme().colors.danger + '12',
            }}
            hoverStyle={{
              backgroundColor: props.stopping
                ? theme().colors.muted + '22'
                : theme().colors.danger + '20',
            }}
            activeStyle={{
              backgroundColor: props.stopping
                ? theme().colors.muted + '30'
                : theme().colors.danger + '2e',
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <If
              when={props.stopping}
              else={<Icon name="stop" size={10} color={theme().colors.danger} />}
            >
              <LoadingIndicator size={10} color={theme().colors.muted} label={tr('Stopping…')} />
            </If>
            <Text
              style={{
                fontSize: FONT_SIZES.small,
                color: props.stopping ? theme().colors.muted : theme().colors.danger,
              }}
            >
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
  const theme = () => useResolvedTheme();
  const pillFill = () => theme().colors.raised;
  const accentLabel = () => {
    const t = theme();
    const bg = pillFill();
    const hover = layeredColor(bg, t.colors.text, 'hover', t.dark, t.highContrast);
    const press = layeredColor(bg, t.colors.text, 'press', t.dark, t.highContrast);
    return resolveReadableToneAcross(t.colors.accentText, [bg, hover, press], {
      dark: darkBackground(bg),
      highContrast: t.highContrast,
    });
  };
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
                      borderRadius: resolveThemeNominalRadius(theme(), PILL),
                      backgroundColor: pillFill(),
                      borderWidth: theme().geometry.lineWidth,
                      borderColor: theme().colors.lineSoft,
                    }}
                  >
                    <Text
                      style={[
                        { fontSize: FONT_SIZES.small, color: theme().colors.secondary },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {label()}
                    </Text>
                  </View>
                }
              >
                <Button
                  emphasis="quiet"
                  accessibilityLabel={label()}
                  onPress={() => props.onOpenAgent(mention())}
                  style={{
                    maxWidth: '100%',
                    paddingHorizontal: 8,
                    paddingVertical: 3,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    backgroundColor: pillFill(),
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.lineSoft,
                  }}
                  hoverStyle={{
                    backgroundColor: layeredColor(
                      pillFill(),
                      theme().colors.text,
                      'hover',
                      theme().dark,
                      theme().highContrast,
                    ),
                  }}
                  activeStyle={{
                    backgroundColor: layeredColor(
                      pillFill(),
                      theme().colors.text,
                      'press',
                      theme().dark,
                      theme().highContrast,
                    ),
                  }}
                  focusStyle={resolveFocusRingStyle(theme())}
                >
                  <Text
                    style={[
                      { fontSize: FONT_SIZES.small, color: accentLabel() },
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
  const theme = () => useResolvedTheme();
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
                  emphasis="quiet"
                  accessibilityLabel={member().title || tr('Untitled conversation')}
                  onPress={() => props.onOpenAgent(roomMemberId(member()))}
                  style={[
                    {
                      marginLeft: idx() === 0 ? 0 : -4,
                      borderRadius: 9,
                      borderWidth: 1.5,
                      borderColor: theme().colors.background,
                      overflow: 'hidden',
                    },
                    pulse,
                  ]}
                >
                  <RoomAvatar
                    id={() => roomMemberId(member())}
                    name={() => member().title}
                    size={15}
                    fontSize={FONT_SIZES.micro}
                    sessionId={props.sessionId}
                    avatarId={() => member().avatarId}
                  />
                </Button>
              );
            }}
          </Each>
        </View>
        <AgentLoader
          state={() => 'working'}
          size={16}
          surface={() => theme().surfaces.panel.background}
        />
        <ShimmerText text={summary()} style={captionStyleOf(theme())} />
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
  const theme = () => useResolvedTheme();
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
                  emphasis="quiet"
                  accessibilityLabel={tr('Room members')}
                  onPress={props.onOpenMembers}
                  style={{
                    width: 38,
                    height: 38,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    borderWidth: theme().geometry.lineWidth,
                    borderStyle: 'dashed',
                    borderColor: theme().colors.line,
                    alignItems: 'center',
                    justifyContent: 'center',
                  }}
                  hoverStyle={{
                    backgroundColor: theme().surfaces.panel.states.hover,
                    borderColor: theme().colors.accent,
                  }}
                  activeStyle={{
                    backgroundColor: theme().surfaces.panel.states.press,
                    borderColor: theme().colors.accent,
                  }}
                >
                  <Icon name="plus" size={14} color={theme().colors.muted} />
                </Button>
              )}
            </Each>
          }
        >
          <Each of={active().slice(0, 6)} key={roomSeatId}>
            {(member) => (
              <Button
                emphasis="bare"
                accessibilityLabel={props.name(roomMemberId(member()))}
                tooltip={renderTip(() => props.name(roomMemberId(member())))}
                onPress={() => props.onOpenAgent(roomMemberId(member()))}
                style={{ borderRadius: 19, overflow: 'hidden' }}
                hoverStyle={{ opacity: 0.9 }}
                activeStyle={{ opacity: 0.78 }}
              >
                <RoomAvatar
                  id={() => roomMemberId(member())}
                  name={() => props.name(roomMemberId(member()))}
                  size={38}
                  fontSize={FONT_SIZES.title}
                  fontWeight={FONT_WEIGHTS.medium}
                  sessionId={props.sessionId}
                  avatarId={() => member().avatarId}
                />
              </Button>
            )}
          </Each>
        </If>
      </View>
      <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
        {tr('Take a seat hint')}
      </Text>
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
  searchSessions(query: string, picker?: RoomAgentPicker): Promise<AgentSession[]>;
  onOpenAgent(id: string): void;
  onChanged(): Promise<void>;
  onClose(): void;
}) {
  const theme = () => useResolvedTheme();
  const query = signal('');
  const activeMembers = () => props.members().filter((m) => !m.unavailable && !m.archived);
  const candidateRoot = signal<string | null>(null);
  const candidateLimit = 8;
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
    const picker: RoomAgentPicker = {
      excluded: new Set(
        activeMembers()
          .filter((member) => (member.rootId ?? null) === rootId)
          .map((member) => member.sessionId),
      ),
      limit: candidateLimit,
      current: () => alive && current === gen,
    };
    const search =
      rootId && props.directory
        ? props.directory.searchAgents(rootId, q, picker)
        : props.searchSessions(q, picker);
    void search
      .then((list) => {
        if (picker.current())
          candidates.set(list.map((session) => ({ session, rootId: rootId ?? undefined })));
      })
      .catch((reason) => {
        if (picker.current()) error.set(reason instanceof Error ? reason.message : String(reason));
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
      .slice(0, candidateLimit);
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
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.raised,
            }}
          >
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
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
                      backgroundColor: roomLinkTone(link(), theme()),
                    }}
                  />
                  <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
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
              borderRadius: resolveThemeNominalRadius(theme(), 8),
              backgroundColor: theme().colors.raised,
            }}
          >
            <RoomAvatar
              id="human"
              name={() => ownerDisplayName() || tr('You')}
              size={28}
              fontSize={FONT_SIZES.caption}
              sessionId={props.sessionId}
              avatarId={() => props.ownerAvatarId?.()}
            />
            <If
              when={editingId() === 'human'}
              else={
                <>
                  <View style={{ flex: 1, minWidth: 0 }}>
                    <Text
                      style={[
                        { ...bodyStyleOf(theme()), color: theme().colors.text },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {ownerDisplayName() || tr('You')}
                    </Text>
                    <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                      {ownerDisplayName() ? tr('You') : tr('Room owner')}
                    </Text>
                  </View>
                  <If when={!theme().terminal}>
                    <Button
                      accessibilityLabel={tr('Change avatar')}
                      tooltip={renderTip(() => tr('Change avatar'))}
                      disabled={busy()}
                      onPress={() => void uploadAvatar({ kind: 'owner' })}
                      style={{
                        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                        minHeight: 24,
                        paddingVertical: 0,
                      }}
                      emphasis="bare"
                      {...filledStateStyles(theme(), theme().colors.raised)}
                    >
                      <Icon name="camera" size={13} color={theme().colors.muted} />
                    </Button>
                  </If>
                  <If when={Boolean(props.ownerAvatarId?.())}>
                    <Button
                      accessibilityLabel={tr('Remove avatar')}
                      tooltip={renderTip(() => tr('Remove avatar'))}
                      disabled={busy()}
                      onPress={() => void clearAvatar({ kind: 'owner' })}
                      style={{
                        ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                        minHeight: 24,
                        paddingVertical: 0,
                      }}
                      emphasis="bare"
                      {...filledStateStyles(theme(), theme().colors.raised)}
                    >
                      <Icon name="trash" size={13} color={theme().colors.muted} />
                    </Button>
                  </If>
                  <Button
                    accessibilityLabel={tr('Rename')}
                    tooltip={renderTip(() => tr('Rename'))}
                    disabled={busy()}
                    onPress={startRenameOwner}
                    style={{
                      ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                      minHeight: 24,
                      paddingVertical: 0,
                    }}
                    emphasis="bare"
                    {...filledStateStyles(theme(), theme().colors.raised)}
                  >
                    <Icon name="edit" size={13} color={theme().colors.muted} />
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
                  ...inputStyleOf(theme(), isTouchIdiom()),
                  flex: 1,
                  minWidth: 0,
                  color: theme().colors.text,
                  placeholderColor: theme().colors.muted,
                  backgroundColor: theme().surfaces.sheet.background,
                  borderWidth: theme().geometry.lineWidth,
                  borderColor: theme().colors.line,
                  borderRadius: resolveInputBorderRadius(theme()),
                  paddingHorizontal: 8,
                  paddingVertical: 4,
                }}
                focusStyle={{ borderColor: theme().colors.accent }}
              />
              <Button
                accessibilityLabel={tr('Save')}
                tooltip={renderTip(() => tr('Save'))}
                disabled={busy()}
                onPress={() => void saveOwnerRename()}
                style={{
                  ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                  minHeight: 24,
                  paddingVertical: 0,
                }}
                emphasis="bare"
                {...filledStateStyles(theme(), theme().colors.raised)}
              >
                <Icon name="check" size={13} color={theme().colors.accentText} />
              </Button>
              <Button
                accessibilityLabel={tr('Cancel')}
                tooltip={renderTip(() => tr('Cancel'))}
                disabled={busy()}
                onPress={cancelRename}
                style={{
                  ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                  minHeight: 24,
                  paddingVertical: 0,
                }}
                emphasis="bare"
                {...filledStateStyles(theme(), theme().colors.raised)}
              >
                <Icon name="close" size={13} color={theme().colors.muted} />
              </Button>
            </If>
          </View>
        </If>
        <If when={activeMembers().length === 0}>
          <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
            {tr('No members yet')}
          </Text>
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
                borderRadius: resolveThemeNominalRadius(theme(), 8),
                backgroundColor: theme().colors.raised,
              }}
            >
              <RoomAvatar
                id={() => roomMemberId(member())}
                name={() => memberLabel(member())}
                size={28}
                fontSize={FONT_SIZES.caption}
                sessionId={props.sessionId}
                avatarId={() => member().avatarId}
              />
              <If
                when={editingId() === roomSeatId(member())}
                else={
                  <>
                    <Button
                      emphasis="quiet"
                      accessibilityLabel={memberLabel(member())}
                      tooltip={renderTip(() =>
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
                      style={{
                        flex: 1,
                        minWidth: 0,
                        minHeight: 0,
                        flexDirection: 'column',
                        alignItems: 'stretch',
                        paddingHorizontal: 0,
                        paddingVertical: 0,
                      }}
                    >
                      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                        <Text
                          style={[
                            { ...bodyStyleOf(theme()), color: theme().colors.text, flexShrink: 1 },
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
                              borderRadius: resolveThemeNominalRadius(theme(), PILL),
                              backgroundColor: theme().surfaces.panel.states.selected,
                            }}
                          >
                            <Text
                              style={{
                                fontSize: FONT_SIZES.small,
                                fontWeight: FONT_WEIGHTS.medium,
                                color: theme().colors.accentText,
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
                          style={[
                            { ...captionStyleOf(theme()), color: theme().colors.muted },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {[lastCheckText(member()), member().roleName, member().backendLabel]
                            .filter(Boolean)
                            .join(' · ')}
                        </Text>
                      </If>
                      <If when={(member().sharedRooms?.length ?? 0) > 0}>
                        <Text
                          style={[
                            { ...captionStyleOf(theme()), color: theme().colors.muted },
                            { numberOfLines: 1 },
                          ]}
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
                            tooltip={renderTip(() =>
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
                              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                              minHeight: 24,
                              backgroundColor: isDefault()
                                ? theme().surfaces.panel.states.selected
                                : theme().colors.raised,
                            }}
                            emphasis="bare"
                            {...filledStateStyles(
                              theme(),
                              isDefault()
                                ? theme().surfaces.panel.states.selected
                                : theme().colors.raised,
                            )}
                          >
                            <Icon
                              name="bot"
                              size={13}
                              color={isDefault() ? theme().colors.accentText : theme().colors.muted}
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
                      <If when={!theme().terminal}>
                        <Button
                          accessibilityLabel={tr('Change avatar')}
                          tooltip={renderTip(() => tr('Change avatar'))}
                          disabled={busy()}
                          onPress={() => {
                            const target = avatarTarget(member());
                            if (target) void uploadAvatar(target);
                          }}
                          style={{
                            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                            minHeight: 24,
                            paddingVertical: 0,
                          }}
                          emphasis="bare"
                          {...filledStateStyles(theme(), theme().colors.raised)}
                        >
                          <Icon name="camera" size={13} color={theme().colors.muted} />
                        </Button>
                      </If>
                      <If when={Boolean(member().avatarId)}>
                        <Button
                          accessibilityLabel={tr('Remove avatar')}
                          tooltip={renderTip(() => tr('Remove avatar'))}
                          disabled={busy()}
                          onPress={() => {
                            const target = avatarTarget(member());
                            if (target) void clearAvatar(target);
                          }}
                          style={{
                            ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                            minHeight: 24,
                            paddingVertical: 0,
                          }}
                          emphasis="bare"
                          {...filledStateStyles(theme(), theme().colors.raised)}
                        >
                          <Icon name="trash" size={13} color={theme().colors.muted} />
                        </Button>
                      </If>
                    </If>
                    <If when={canRenameMember(member())}>
                      <Button
                        accessibilityLabel={tr('Rename')}
                        tooltip={renderTip(() => tr('Rename'))}
                        disabled={props.guest ? guestMutationsDisabled() : busy()}
                        onPress={() => startRename(member())}
                        style={{
                          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                          minHeight: 24,
                          paddingVertical: 0,
                        }}
                        emphasis="bare"
                        {...filledStateStyles(theme(), theme().colors.raised)}
                      >
                        <Icon name="edit" size={13} color={theme().colors.muted} />
                      </Button>
                    </If>
                    <If when={isOwnGuestAgent(member())}>
                      <Button
                        accessibilityLabel={tr('Change Agent')}
                        tooltip={renderTip(() => tr('Change Agent'))}
                        disabled={guestMutationsDisabled()}
                        onPress={() => openGuestAgentPicker(member())}
                        style={{
                          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                          minHeight: 24,
                          paddingVertical: 0,
                        }}
                        emphasis="bare"
                        {...filledStateStyles(theme(), theme().colors.raised)}
                      >
                        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
                          {tr('Change')}
                        </Text>
                      </Button>
                      <Button
                        accessibilityLabel={tr('Unbind Agent')}
                        tooltip={renderTip(() => tr('Unbind Agent'))}
                        disabled={guestMutationsDisabled()}
                        onPress={() => void unbindGuestAgent()}
                        style={{
                          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                          minHeight: 24,
                          paddingVertical: 0,
                        }}
                        emphasis="bare"
                        {...filledStateStyles(theme(), theme().colors.raised)}
                      >
                        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.danger }}>
                          {tr('Unbind')}
                        </Text>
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
                        style={{
                          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                          minHeight: 24,
                          paddingVertical: 0,
                        }}
                        emphasis="bare"
                        {...filledStateStyles(theme(), theme().colors.raised)}
                      >
                        <Icon name="close" size={13} color={theme().colors.muted} />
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
                    ...inputStyleOf(theme(), isTouchIdiom()),
                    flex: 1,
                    minWidth: 0,
                    color: theme().colors.text,
                    placeholderColor: theme().colors.muted,
                    backgroundColor: theme().surfaces.sheet.background,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    borderRadius: resolveInputBorderRadius(theme()),
                    paddingHorizontal: 8,
                    paddingVertical: 4,
                  }}
                  focusStyle={{ borderColor: theme().colors.accent }}
                />
                <Button
                  accessibilityLabel={tr('Save')}
                  tooltip={renderTip(() => tr('Save'))}
                  disabled={
                    busy() || (Boolean(guestMember(member().sessionId)) && !renameDraft().trim())
                  }
                  onPress={() => void saveRename(member())}
                  style={{
                    ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                    minHeight: 24,
                    paddingVertical: 0,
                  }}
                  emphasis="bare"
                  {...filledStateStyles(theme(), theme().colors.raised)}
                >
                  <Icon name="check" size={13} color={theme().colors.accentText} />
                </Button>
                <Button
                  accessibilityLabel={tr('Cancel')}
                  tooltip={renderTip(() => tr('Cancel'))}
                  disabled={busy()}
                  onPress={cancelRename}
                  style={{
                    ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                    minHeight: 24,
                    paddingVertical: 0,
                  }}
                  emphasis="bare"
                  {...filledStateStyles(theme(), theme().colors.raised)}
                >
                  <Icon name="close" size={13} color={theme().colors.muted} />
                </Button>
              </If>
            </View>
          )}
        </Each>

        <If when={canManageGuestAgent() && (pickingGuestAgent() || !ownGuestAgent())}>
          <View
            style={{
              gap: 8,
              paddingTop: 4,
              borderTopWidth: 1,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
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
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                      backgroundColor: theme().colors.raised,
                      opacity: guestMutationsDisabled() ? 0.5 : 1,
                    }}
                    emphasis="bare"
                    {...filledStateStyles(theme(), theme().colors.raised)}
                  >
                    <Icon name="plus" size={14} color={theme().colors.accentText} />
                    <Text style={{ ...bodyStyleOf(theme()), color: theme().colors.text }}>
                      {tr('Add my Agent')}
                    </Text>
                  </Button>
                </If>
              }
            >
              <Text style={resolveSectionHeaderStyle(theme())}>
                {ownGuestAgent() ? tr('Change Agent') : tr('Add my Agent')}
              </Text>
              <View style={{ gap: 4 }}>
                <If when={guestAgentBaka()}>
                  {(baka) => {
                    const selected = () => selectedGuestSession()?.id === baka().id;
                    return (
                      <Button
                        emphasis="quiet"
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
                          borderRadius: resolveThemeNominalRadius(theme(), 8),
                          backgroundColor: selected()
                            ? theme().surfaces.panel.states.selected
                            : theme().colors.raised,
                        }}
                        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                      >
                        <Icon
                          name="baka"
                          size={15}
                          color={selected() ? theme().colors.accentText : theme().colors.secondary}
                        />
                        <Text
                          style={[
                            { ...bodyStyleOf(theme()), color: theme().colors.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {tr('Local Baka')}
                        </Text>
                        <If when={selected()}>
                          <Icon name="check" size={14} color={theme().colors.accentText} />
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
                    ...inputStyleOf(theme(), isTouchIdiom()),
                    color: theme().colors.text,
                    placeholderColor: theme().colors.muted,
                    backgroundColor: theme().colors.raised,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    borderRadius: resolveInputBorderRadius(theme()),
                    paddingHorizontal: 10,
                    paddingVertical: 7,
                  }}
                  focusStyle={{ borderColor: theme().colors.accent }}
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
                        emphasis="quiet"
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
                          borderRadius: resolveThemeNominalRadius(theme(), 8),
                          backgroundColor: selected()
                            ? theme().surfaces.panel.states.selected
                            : 'transparent',
                        }}
                        hoverStyle={{ backgroundColor: theme().surfaces.panel.states.hover }}
                        activeStyle={{ backgroundColor: theme().surfaces.panel.states.press }}
                      >
                        <Text
                          style={[
                            { ...bodyStyleOf(theme()), color: theme().colors.text, flex: 1 },
                            { numberOfLines: 1 },
                          ]}
                        >
                          {label()}
                        </Text>
                        <RoomHomeLabel title={() => session().homeRoomTitle} />
                        <If when={selected()}>
                          <Icon name="check" size={14} color={theme().colors.accentText} />
                        </If>
                      </Button>
                    );
                  }}
                </Each>
              </View>
              <View style={{ gap: 4 }}>
                <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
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
                    ...inputStyleOf(theme(), isTouchIdiom()),
                    color: theme().colors.text,
                    placeholderColor: theme().colors.muted,
                    backgroundColor: theme().colors.raised,
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: theme().colors.line,
                    borderRadius: resolveInputBorderRadius(theme()),
                    paddingHorizontal: 10,
                    paddingVertical: 7,
                  }}
                  focusStyle={{ borderColor: theme().colors.accent }}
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
            <View
              style={{
                gap: 6,
                paddingTop: 4,
                borderTopWidth: 1,
                borderTopColor: theme().colors.lineSoft,
              }}
            >
              <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}>
                <Text
                  style={{
                    ...resolveSectionHeaderStyle(theme()),
                    flex: 1,
                  }}
                >
                  {tr('Add from role')}
                </Text>
                <Button
                  emphasis="quiet"
                  accessibilityLabel={tr('Use isolated worktree')}
                  onPress={() => useWorktree.set(!useWorktree())}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 4,
                    paddingHorizontal: 8,
                    paddingVertical: 3,
                    borderRadius: resolveThemeNominalRadius(theme(), PILL),
                    backgroundColor: useWorktree()
                      ? theme().surfaces.panel.states.selected
                      : 'transparent',
                    borderWidth: theme().geometry.lineWidth,
                    borderColor: useWorktree() ? theme().colors.accent : theme().colors.line,
                  }}
                >
                  <Icon
                    name="gitBranch"
                    size={12}
                    color={useWorktree() ? theme().colors.accentText : theme().colors.muted}
                  />
                  <Text
                    style={{
                      ...captionStyleOf(theme()),
                      color: useWorktree() ? theme().colors.accentText : theme().colors.muted,
                    }}
                  >
                    {tr('Use isolated worktree')}
                  </Text>
                </Button>
              </View>
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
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
                        tooltip={renderTip(tip)}
                        disabled={disabled()}
                        onPress={() => void spawnRole(role())}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 5,
                          paddingHorizontal: 10,
                          paddingVertical: 6,
                          borderRadius: resolveThemeNominalRadius(theme(), PILL),
                          backgroundColor: theme().colors.raised,
                          opacity: unavailable() ? 0.5 : 1,
                        }}
                        emphasis="bare"
                        {...filledStateStyles(theme(), theme().colors.raised)}
                      >
                        <Icon
                          name="plus"
                          size={12}
                          color={unavailable() ? theme().colors.muted : theme().colors.accentText}
                        />
                        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
                          {role().name}
                        </Text>
                        <Text
                          style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}
                        >
                          {roomRoleAccess(role().permissions)}
                        </Text>
                      </Button>
                    );
                  }}
                </Each>
              </View>
            </View>
          </If>
          <View
            style={{
              gap: 6,
              paddingTop: 4,
              borderTopWidth: 1,
              borderTopColor: theme().colors.lineSoft,
            }}
          >
            <Text style={resolveSectionHeaderStyle(theme())}>
              {tr('Add existing conversation')}
            </Text>
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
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
                        emphasis="quiet"
                        accessibilityLabel={label()}
                        disabled={busy()}
                        onPress={() => {
                          error.set('');
                          candidateRoot.set(id());
                        }}
                        style={{
                          ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
                          backgroundColor:
                            selectedRoot() === id()
                              ? theme().surfaces.panel.states.selected
                              : 'transparent',
                        }}
                      >
                        <Text
                          style={{
                            ...captionStyleOf(theme()),
                            color:
                              selectedRoot() === id()
                                ? theme().colors.accentText
                                : theme().colors.text,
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
                ...inputStyleOf(theme(), isTouchIdiom()),
                color: theme().colors.text,
                backgroundColor: theme().colors.raised,
                borderWidth: theme().geometry.lineWidth,
                borderColor: theme().colors.line,
                borderRadius: resolveInputBorderRadius(theme()),
                padding: 8,
              }}
              focusStyle={{ borderColor: theme().colors.accent }}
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
                    emphasis="quiet"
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
                      borderRadius: resolveThemeNominalRadius(theme(), 8),
                    }}
                  >
                    <Icon name="plus" size={13} color={theme().colors.accentText} />
                    <Text
                      style={[
                        { ...bodyStyleOf(theme()), color: theme().colors.text, flex: 1 },
                        { numberOfLines: 1 },
                      ]}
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
        <Text style={{ ...captionStyleOf(theme()), color: theme().colors.danger }}>{error()}</Text>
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
  const theme = () => useResolvedTheme();
  const seat = RoomSeats();
  const localTab = signal<RoomInspectorTab>('members');
  const tab = () => props.tab?.() ?? localTab();
  const selectTab = (next: RoomInspectorTab) => {
    if (props.onSelectTab) props.onSelectTab(next);
    else localTab.set(next);
  };
  const inspectorTab = (id: RoomInspectorTab, label: () => string) => (
    <Tab
      accessibilityLabel={label()}
      selected={tab() === id}
      onPress={() => selectTab(id)}
      hoverStyle={
        tab() === id ? undefined : { backgroundColor: theme().surfaces.panel.states.hover }
      }
      activeStyle={
        tab() === id ? undefined : { backgroundColor: theme().surfaces.panel.states.press }
      }
      focusVisibleStyle={
        theme().terminal && tab() === id
          ? { backgroundColor: theme().colors.pressed }
          : resolveFocusRingStyle(theme())
      }
      style={{
        height: 26,
        minHeight: 26,
        paddingHorizontal: 8,
        paddingVertical: 0,
        justifyContent: 'center',
        borderRadius: resolveThemeNominalRadius(theme(), 6),
        backgroundColor: theme().terminal && tab() === id ? theme().colors.raised : 'transparent',
      }}
    >
      <Text
        style={{
          ...captionStyleOf(theme()),
          fontWeight: tab() === id ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
          color: tab() === id ? theme().colors.text : theme().colors.muted,
          fontVariant: ['tabular-nums'],
        }}
      >
        {label()}
      </Text>
    </Tab>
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
            fontSize={FONT_SIZES.micro}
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
                backgroundColor: isWaiting() ? theme().colors.warning : theme().colors.accent,
                borderWidth: 1.5,
                borderColor: theme().colors.background,
              }}
            />
          </If>
        </View>
        <View style={{ flex: 1, minWidth: 0, gap: 1 }}>
          <Text
            style={[
              {
                fontSize: FONT_SIZES.secondary,
                fontWeight: isInspected() ? FONT_WEIGHTS.medium : FONT_WEIGHTS.regular,
                color: isInspected() ? theme().colors.accentText : theme().colors.text,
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
                  fontSize: FONT_SIZES.caption,
                  color: isWaiting()
                    ? theme().colors.warning
                    : isWorking()
                      ? theme().colors.accentText
                      : theme().colors.muted,
                },
                { numberOfLines: 1 },
              ]}
            >
              {status()!}
            </Text>
          </If>
          <If when={!isHuman() && (member().sharedRooms?.length ?? 0) > 0}>
            <Text
              style={[
                { fontSize: FONT_SIZES.caption, color: theme().colors.muted },
                { numberOfLines: 1 },
              ]}
            >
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
      borderRadius: resolveThemeNominalRadius(theme(), 6),
      backgroundColor: isInspected() ? theme().surfaces.panel.states.selected : 'transparent',
    };
    return (
      <If when={!isHuman()} else={<View style={rowStyle}>{content}</View>}>
        <View style={{ position: 'relative' }}>
          <Button
            emphasis="quiet"
            accessibilityLabel={label()}
            tooltip={renderTip(() =>
              !isHuman() && (member().sharedRooms?.length ?? 0) > 0
                ? sharedRoomsTip(member())
                : undefined,
            )}
            selected={isInspected()}
            onPress={() => props.onOpenAgent(id())}
            style={{ ...rowStyle, paddingRight: showsChecks() ? 36 : 8 }}
            focusStyle={resolveFocusRingStyle(theme())}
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
        borderLeftWidth: theme().geometry.lineWidth,
        borderLeftColor: theme().colors.lineSoft,
        backgroundColor: theme().colors.background,
        flexDirection: 'column',
      }}
    >
      <Tabs
        variant="pill"
        orientation="horizontal"
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          paddingHorizontal: 10,
          paddingVertical: 8,
          borderBottomWidth: theme().geometry.lineWidth,
          borderBottomColor: theme().colors.lineSoft,
        }}
        indicatorStyle={{
          top: 8,
          bottom: 8,
          borderRadius: resolveThemeNominalRadius(theme(), 6),
          backgroundColor: theme().surfaces.panel.states.selected,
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
              <Text
                style={{
                  ...resolveSectionHeaderStyle(theme()),
                  paddingHorizontal: 8,
                  paddingBottom: 4,
                }}
              >
                {`${tr('Members')} · ${humanMembers().length}`}
              </Text>
              <Each of={humanMembers()} key={roomSeatId}>
                {(member) => renderMemberRow(member)}
              </Each>
            </View>
          </If>
          <If when={agentMembers().length > 0}>
            <View style={{ gap: 2 }}>
              <Text
                style={{
                  ...resolveSectionHeaderStyle(theme()),
                  paddingHorizontal: 8,
                  paddingBottom: 4,
                }}
              >
                {`${tr('Agent')} · ${agentMembers().length}`}
              </Text>
              <Each of={agentMembers()} key={roomSeatId}>
                {(member) => renderMemberRow(member)}
              </Each>
            </View>
          </If>
          <Button
            emphasis="quiet"
            accessibilityLabel={tr('Room members')}
            onPress={props.onOpenMembers}
            style={{
              ...resolveControlStyle(theme(), { touch: isTouchIdiom() }),
              flexDirection: 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: 6,
              marginTop: 4,
              borderWidth: theme().geometry.lineWidth,
              borderColor: theme().colors.line,
            }}
            focusStyle={resolveFocusRingStyle(theme())}
          >
            <If when={!props.guest}>
              <Icon name="plus" size={12} color={theme().colors.secondary} />
            </If>
            <Text style={{ ...captionStyleOf(theme()), color: theme().colors.secondary }}>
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
                  ...captionStyleOf(theme()),
                  color: theme().colors.muted,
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
                      emphasis="quiet"
                      accessibilityLabel={
                        formatRoomPreviewText(msg().content.text) || tr('View replied message')
                      }
                      onPress={() => props.onJump(msg().id)}
                      style={{
                        flex: 1,
                        paddingHorizontal: 8,
                        paddingVertical: 6,
                        borderRadius: resolveThemeNominalRadius(theme(), 6),
                      }}
                      focusStyle={resolveFocusRingStyle(theme())}
                    >
                      <Text
                        style={[
                          { ...captionStyleOf(theme()), color: theme().colors.secondary },
                          { numberOfLines: 3 },
                        ]}
                      >
                        {formatRoomPreviewText(msg().content.text)}
                      </Text>
                    </Button>
                    <If when={!props.guest}>
                      <Button
                        emphasis="quiet"
                        accessibilityLabel={tr('Unpin message')}
                        onPress={() => props.onUnpin(msg().id)}
                        style={{
                          width: 24,
                          minHeight: 24,
                          height: 24,
                          paddingHorizontal: 0,
                          paddingVertical: 0,
                          borderRadius: resolveThemeNominalRadius(theme(), 6),
                          alignItems: 'center',
                          justifyContent: 'center',
                        }}
                        focusStyle={resolveFocusRingStyle(theme())}
                      >
                        <Icon name="close" size={11} color={theme().colors.muted} />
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
                <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                  {tr('Host')}
                </Text>
                <Text
                  style={[
                    { ...captionStyleOf(theme()), color: theme().colors.text, flexShrink: 1 },
                    { numberOfLines: 1 },
                  ]}
                >
                  {props.hostName!}
                </Text>
              </View>
            </If>
            <View style={{ flexDirection: 'row', justifyContent: 'space-between', gap: 8 }}>
              <Text style={{ ...captionStyleOf(theme()), color: theme().colors.muted }}>
                {tr('Connection')}
              </Text>
              <If
                when={guestLink()}
                else={
                  <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
                    <View
                      style={{
                        width: 6,
                        height: 6,
                        borderRadius: 3,
                        backgroundColor: theme().colors.warning,
                      }}
                    />
                    <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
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
                        backgroundColor: roomLinkTone(link(), theme()),
                      }}
                    />
                    <Text style={{ ...captionStyleOf(theme()), color: theme().colors.text }}>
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

export function SubtleNumber(props: { value: number | string; style?: Record<string, unknown> }) {
  const theme = () => useResolvedTheme();
  const progress = createAnimatedValue(1);
  const direction = signal<1 | -1>(1);
  let last = untracked(() => props.value);
  effect(() => {
    const next = props.value;
    if (next === last) return;
    const prevNum = Number(last);
    const nextNum = Number(next);
    direction.set(
      Number.isFinite(prevNum) && Number.isFinite(nextNum) && nextNum < prevNum ? -1 : 1,
    );
    last = next;
    if (theme().terminal || reduceMotion()) {
      progress.stop();
      progress.set(1);
      return;
    }
    progress.stop();
    progress.set(0);
    void progress.timing(1, {
      duration: theme().motion.swapText,
      easing: Easing.bezier(...theme().motion.easeCurve),
    });
  });
  cleanup(() => progress.stop());
  return (
    <If
      when={!theme().terminal}
      else={
        <Text style={[{ fontVariant: ['tabular-nums'] }, props.style]}>{String(props.value)}</Text>
      }
    >
      <View
        style={{
          opacity: progress.interpolate({ inputRange: [0, 1], outputRange: [0.35, 1] }),
          transform: [
            {
              translateY: progress.interpolate({
                inputRange: [0, 1],
                outputRange: [direction() * 3, 0],
              }),
            },
          ],
        }}
      >
        <Text style={[{ fontVariant: ['tabular-nums'] }, props.style]}>{String(props.value)}</Text>
      </View>
    </If>
  );
}

export type RoomInfoTarget = {
  readonly id: string;
  readonly title: string;
  readonly detail: string;
  readonly guest: boolean;
  readonly muted?: boolean;
};

export function RoomInfo(props: {
  host: Host;
  room: RoomInfoTarget;
  setMuted(sessionId: string, muted: boolean): Promise<boolean>;
  close(): void;
}) {
  const theme = () => useResolvedTheme();
  const room = props.room;
  const state = signal<Output<'agent', 'roomState'> | null>(null);
  const members = computed(() =>
    state()
      ?.members.filter((member) => !member.unavailable && !member.archived)
      .map((member) =>
        member.sessionId === 'human'
          ? roomOwnerLabel(member.title, tr('Room owner'))
          : member.title,
      )
      .join(' · '),
  );
  const error = signal('');
  const mutedBusy = signal(false);
  const muted = () => state()?.muted ?? room.muted === true;
  const load = async () => {
    error.set('');
    try {
      state.set(await props.host.query('agent', 'roomState', { sessionId: room.id }));
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    }
  };
  const toggleMuted = async () => {
    if (mutedBusy() || !state()) return;
    mutedBusy.set(true);
    error.set('');
    try {
      const next = await props.setMuted(room.id, !muted());
      const current = state();
      if (current) state.set({ ...current, muted: next });
    } catch (reason) {
      error.set(reason instanceof Error ? reason.message : String(reason));
    } finally {
      mutedBusy.set(false);
    }
  };
  void load();
  return (
    <ModalDialog
      size="form"
      accessibilityLabel={tr('Room info')}
      dismissOnBackdrop
      onCancel={props.close}
    >
      <DialogHeader title={room.title} wrapTitle detail={room.detail} />
      <If when={error()}>
        <InlineCallout
          tone="danger"
          message={error()}
          action={{ label: tr('Retry'), onPress: () => void load() }}
        />
      </If>
      <If when={!error() && !state()}>
        <LoadingIndicator />
      </If>
      <If when={state()?.topic}>
        <Text style={{ ...bodyStyleOf(theme()), color: theme().colors.text, numberOfLines: 4 }}>
          {state()?.topic}
        </Text>
      </If>
      <If when={!room.guest && Boolean(state())}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
          }}
        >
          <Text style={{ ...bodyStyleOf(theme()), color: theme().colors.text }}>
            {tr('Mute notifications')}
          </Text>
          <SettingsSwitchControl
            accessibilityLabel={tr('Mute notifications')}
            checked={muted()}
            disabled={mutedBusy()}
            onChange={() => void toggleMuted()}
          />
        </View>
      </If>
      <If when={members()}>
        <View style={{ gap: 4 }}>
          <Text style={resolveSectionHeaderStyle(theme())}>{tr('Room members')}</Text>
          <Text style={{ ...bodyStyleOf(theme()), color: theme().colors.text, numberOfLines: 4 }}>
            {members()}
          </Text>
        </View>
      </If>
      <DialogFooter>
        <Button size="sm" emphasis="quiet" label={tr('Close')} onPress={props.close} />
      </DialogFooter>
    </ModalDialog>
  );
}

export function RoomMenuItem(props: {
  label: string;
  hint?: string;
  danger?: boolean;
  select(): void;
}) {
  return (
    <MenuItem
      label={props.label}
      shortcut={props.hint}
      destructive={props.danger}
      onSelect={props.select}
      style={{ minWidth: 160 }}
    />
  );
}
