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
  offlineFailure,
  retryIndex,
  localHosts,
  type LocalRef,
  offlineHost,
} from '../../state/offline';
import {
  announce,
  lifecycle,
  type AnimatedValue,
  type GestureResponderEvent,
  type PressEvent,
  cleanup,
  createAnimatedValue,
  fontScale,
  computed,
  effect,
  inputModality,
  keymap,
  type NativeComponentRef,
  type ViewRef,
  platform,
  untracked,
  reduceMotion,
  resource,
  type Bounds,
  type JSX,
  type ScrollRef,
  type Signal,
  keyboardFrame,
  safeAreaInsets,
  Scroll,
  signal,
  Text,
  View,
  token,
  windowSize,
} from 'nsh';
import type { LogicalProjectGroup } from '../../../../workbench/app/scopedRoots';
import { ThinkingMark, ShimmerText } from '../../ui/ThinkingMark';
import {
  AlertDialog,
  ContextMenu,
  createNavStack,
  Dialog,
  Input,
  MenuButton,
  NavPage,
  NavStack,
  Sheet,
  Tab,
  Tabs,
} from 'nsh/base';
import { hasAgentEndpoint, type AgentHistoryPage } from '../../bridge';
import { formatCount, formatRelativeTime, tr } from '../../locale';
import {
  activeHostInfo,
  connectedHosts,
  directoryStatus,
  handleIncomingUrl,
  hasOfflineMirror,
  hostListStatus,
  connectSavedHost,
  hostStatusKind,
  hostById,
  hostStatusText,
  hostConnectionProgress,
  retryDisconnectedHosts,
  joinedServer,
  openAddComputerFlow,
  savedHosts,
  scopedHosts,
  serverConfigured,
  showToast,
  selectedScopeRootId,
  selectScope,
} from '../../state/hostPool';
import { mergeHostSyncError, retryHostNotice } from '../../state/hostNotices';
import { parseRoomInviteUri, type RoomComputer } from '../../state/roomInvite';
import { CatalogSearch } from '../../ui/CatalogSearch';
import { hapticSelection } from '../../state/preferences';
import {
  changeSessionArchive,
  hostSessions,
  deleteSession,
  manageRoom,
  chatSection,
  setCatalogBrowsing,
  refreshAllSessions,
  hostSessionSync,
  retryHostSessions,
  renameSession,
  sessionSearchQuery,
  canLoadMoreSessions,
  loadingMoreSessions,
  loadMoreSessions,
  setSessionSearchQuery,
  setShowingArchivedSessions,
  showingArchivedSessions,
  togglePinSession,
  filteredSessions,
  findRoomAgents,
  refreshJoinedRooms,
  scopedBakas,
  scopedJoinedRooms,
  type JoinedRoom,
  scopedCatalogComplete,
  scopedSessionLoad,
  changeHostBakaWorkItem,
  hostBakaWorkItemForSession,
  hostBakaWorkItems,
  isKnownHostBakaSession,
  openHostBaka,
  markHostBakaRead,
  markSessionsRead,
  activeHostBakaSessionId,
  watchUnreadChats,
  readRoom,
  previewGeneration,
  readPreview,
  type RoomMember,
  type ScopedSession,
} from '../../state/sessions';
import { motion, spacing, type } from '../../theme/tokens';
import {
  ActionButton,
  Button,
  EmptyState,
  glassSurfaceStyle,
  GroupDivider,
  GroupRow,
  Icon,
  InsetGroup,
  ScopePills,
  ScreenHeader,
  SearchField,
  StatusDot,
  type ScopePillItem,
} from '../../ui';
import { HostListNotices } from '../../ui/HostListNotices';
import { ListSkeleton } from '../../ui/Skeleton';
import { confirmDiscard, SheetHeader, sheetInsets } from '../../ui/SheetHeader';
import { createChatProjects, type ProjectDisclosure } from '../../state/chatProjects';
import { interactionBadge, interactionTitle } from '../../approval';
import { allInboxItems, waitingRoomAgents, hostInboxSync, type InboxItem } from '../../state/inbox';
import {
  chatTabMembership,
  isUnreadChat,
  includeRoomAgents,
  roomRemovalPlan,
  type RemovalChoice,
} from '../../state/sessionCatalogCore';
import { SettingSwitch } from '../settings/SettingsForm';
import { ChatSheet } from './ChatSheet';
import { catalogPager } from './catalogPager';
import { ProjectFilter, projectMenu } from './ProjectFilter';
import { actionWidth, revealOffset, rowReveal } from './chatRowGestures';
import { nearbyRows, scrollingSelectionStroke, type StrokeViewport } from './selectionStroke';
import { catalogInsets, catalogKeyWindow, scrollOffset } from './selectionStrokeModel';
import { recentMessages, updateMenuPreview, type PreviewMessage } from './chatPreview';
import {
  adjacentChatKey,
  bakaReadTarget,
  canMarkUnreadRows,
  unreadTargets,
  selectableChats,
  type Selection,
} from './chatListSelection';
import {
  canAdoptSession,
  enabledAccessibilityActions,
  showManualBadge,
} from '../../state/bakaWorkItems';
import { bakaWorkActionMenuItems, performBakaWorkAction } from './BakaWorkSheet';
import {
  animateEditing,
  ChatListSelectionBar,
  type ChatSelection,
  createChatSelection,
} from './ChatListSelectionBar';

const projectPreviewLimit = 6;

const categories = [
  { id: 'all', label: 'All' },
  { id: 'attention', label: 'Pending' },
  { id: 'unread', label: 'Unread' },
  { id: 'room', label: 'Rooms' },
] as const;
type Category = (typeof categories)[number]['id'];

function ChatTabs(props: {
  children?: JSX.Element;
  scroll?: AnimatedValue;
  onHeight: (height: number) => void;
  selected: Category;
  counts: Partial<Record<Category, number>>;
  onSelect: (category: Category) => void;
  canPage: boolean;
  onNextPage: () => void;
}) {
  const insets = safeAreaInsets();
  const origin = signal<number | null>(null);
  const glassOpacity = computed(() => {
    const y = origin();
    if (!props.scroll || y === null) return 0;
    const edge = y - insets().top;
    return props.scroll.interpolate({
      inputRange: [edge, edge + (reduceMotion() ? 1 : 12)],
      outputRange: [0, 1],
    });
  });
  const width = signal(0);
  let strip: ScrollRef | undefined;
  const frames = new Map<Category, Bounds>();
  const showTab = (id: Category, animated: boolean) => {
    const bounds = frames.get(id);
    if (!bounds || !width()) return;
    // reveal() would also move the vertical catalog to the strip.
    strip?.scrollTo({
      x: Math.max(0, bounds.origin.x + (bounds.size.width - width()) / 2),
      animated,
    });
  };
  effect(() => showTab(props.selected, !reduceMotion()));
  return (
    <View
      onLayout={({ bounds }) => {
        if (!props.scroll) return;
        origin.set(bounds.origin.y);
        props.onHeight(bounds.size.height);
      }}
      style={{
        ...(props.scroll && { position: 'sticky' as const, top: insets().top }),
        backgroundColor: token('grouped-bg'),
        paddingBottom: 4,
        marginBottom: 8,
      }}
    >
      <If when={props.scroll}>
        <View
          style={{
            ...glassSurfaceStyle(spacing.controlRadius),
            position: 'absolute',
            top: 0,
            bottom: 4,
            left: 8,
            right: 8,
            pointerEvents: 'none',
            opacity: glassOpacity(),
          }}
        />
      </If>
      {props.children}
      <Scroll
        style={{ marginHorizontal: 8, borderRadius: spacing.controlRadius, overflow: 'hidden' }}
        horizontal
        scrollsToTop={false}
        ref={(ref) => (strip = ref)}
        scrollbar={false}
        keyboardShouldPersistTaps="handled"
        onLayout={({ bounds }) => {
          width.set(bounds.size.width);
          showTab(props.selected, false);
        }}
      >
        <Tabs
          orientation="horizontal"
          accessibilityLabel={tr('Chats')}
          style={{ flexDirection: 'row' }}
          indicatorStyle={{
            bottom: 0,
            marginHorizontal: 8,
            height: 3,
            borderRadius: spacing.pillRadius,
            backgroundColor: token('primary'),
          }}
        >
          <Each of={categories} key={(tab) => tab.id}>
            {(tab) => {
              const active = () => props.selected === tab().id;
              const label = () => tr(tab().label);
              const count = () => props.counts[tab().id] ?? 0;
              return (
                <Tab
                  testID={'chat-tab-' + tab().id}
                  selected={active()}
                  class={`transition-colors duration-${motion.release} motion-reduce:transition-none`}
                  accessibilityActions={
                    active() && props.canPage ? [{ name: 'nextPage', label: tr('Load more') }] : []
                  }
                  onAccessibilityAction={({ actionName }) => {
                    if (actionName === 'nextPage' && active()) props.onNextPage();
                  }}
                  accessibilityLabel={count() ? label() + ', ' + formatCount(count()) : label()}
                  onLayout={({ bounds }) => {
                    frames.set(tab().id, bounds);
                    if (active()) showTab(tab().id, false);
                  }}
                  onPress={() => props.onSelect(tab().id)}
                  activeStyle={{ backgroundColor: token('row-pressed') }}
                  style={{
                    flexDirection: 'row',
                    alignItems: 'center',
                    justifyContent: 'center',
                    flexShrink: 0,
                    maxWidth: width() || undefined,
                    minWidth: 44,
                    minHeight: 44,
                    paddingHorizontal: 8,
                    paddingVertical: 8,
                    gap: 6,
                    borderRadius: spacing.controlRadius,
                  }}
                >
                  <Text
                    style={{
                      ...type.bodyMedium,
                      color: active() ? token('primary') : token('muted-foreground'),
                      flexShrink: 1,
                    }}
                  >
                    {label()}
                  </Text>
                  <If when={count() > 0}>
                    <Text
                      style={{
                        ...type.caption,
                        fontWeight: '600',
                        fontVariant: ['tabular-nums'],
                        color: active() ? token('primary') : token('foreground'),
                        backgroundColor: active() ? token('primary-tint') : token('surface-muted'),
                        borderRadius: spacing.pillRadius,
                        paddingHorizontal: 6,
                        paddingVertical: 2,
                      }}
                    >
                      {formatCount(count())}
                    </Text>
                  </If>
                </Tab>
              );
            }}
          </Each>
        </Tabs>
      </Scroll>
    </View>
  );
}

const iPad = platform.os === 'ios' && platform.idiom === 'pad';
function previewSender(message: PreviewMessage) {
  const sender = message.sender;
  if (typeof sender !== 'string') return sender.name;
  if (sender === 'You') return tr('You');
  if (sender === 'Agent') return tr('Agent');
  return 'Maka';
}

function ChatPreview(props: {
  item: ScopedSession;
  visible: boolean;
  members: readonly RoomMember[];
  showComputer: boolean;
  onUpdate: () => void;
  onDispose: () => void;
}) {
  const snapshot = signal<{ generation: number; page: AgentHistoryPage } | undefined>(undefined);
  cleanup(() => props.onDispose());
  const generation = computed(() => previewGeneration(props.item));
  const messages = computed(() => {
    const value = snapshot();
    return value && value.generation === generation()
      ? recentMessages(value.page, props.members)
      : [];
  });
  effect(() => {
    if (!props.visible || !snapshot() || generation() === undefined) return;
    messages();
    untracked(() => props.onUpdate());
  });
  effect(() => {
    snapshot.set(undefined);
    if (!props.visible) return;
    const current = generation();
    if (current === undefined) return;
    let cancelled = false;
    const item = untracked(() => props.item);
    void readPreview(item, current)
      .then((page) => {
        if (!cancelled && previewGeneration(props.item) === current) {
          snapshot.set({ generation: current, page });
        }
      })
      .catch((cause) => {
        if (!cancelled) console.warn('Chat preview unavailable', cause);
      });
    return () => {
      cancelled = true;
    };
  });
  return (
    <View
      class="gap-3 p-4"
      style={{
        width: Math.min(320, windowSize().width - 32),
        maxHeight: windowSize().height * 0.45,
        overflow: 'hidden',
        backgroundColor: token('surface'),
      }}
    >
      <View class="gap-1">
        <Text
          style={{
            ...type.headline,
            color: token('foreground'),
            numberOfLines: 2,
            textOverflow: 'ellipsis',
          }}
        >
          {props.item.session.title}
        </Text>
        <If when={props.showComputer}>
          <Text
            style={{
              ...type.footnote,
              color: token('muted-foreground'),
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {props.item.hostName}
          </Text>
        </If>
      </View>
      <If when={messages().length > 0}>
        <View style={{ height: 1, backgroundColor: token('separator') }} />
      </If>
      <Each of={messages()} key={(message) => message.id}>
        {(message) => (
          <View
            class="gap-1"
            style={{
              padding: message().sender === 'You' ? 8 : 0,
              borderRadius: 8,
              backgroundColor:
                message().sender === 'You' ? token('user-bubble-tint') : 'transparent',
            }}
          >
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>
              {previewSender(message())}
            </Text>
            <Text
              style={{
                ...type.body,
                color: token('foreground'),
                numberOfLines: 2,
                textOverflow: 'ellipsis',
              }}
            >
              {message().text}
            </Text>
          </View>
        )}
      </Each>
    </View>
  );
}

const rowMinHeight = 70;
const swipeThreshold = 12;

function rowGestures(
  selection: ChatSelection,
  viewport: () => StrokeViewport | undefined,
  visible: () => readonly string[],
  begin: (keys: string[]) => void,
) {
  const refs = new Map<string, ViewRef>();
  const mode = signal<'starting' | 'extending' | null>(null);
  const rows = rowReveal();
  // Keep the measured header, cards and row widths until the stroke ends.
  const editingLayout = computed(() => selection.editing() && mode() !== 'starting');
  // A pointer press can trail the last touch; assistive activation has clickCount zero.
  let suppressPress = false;
  let firstDown: { timestamp: number; x: number } | undefined;
  let stroke: ReturnType<typeof scrollingSelectionStroke>;
  const cancelStroke = () => {
    if (mode() === 'starting' && selection.editing()) animateEditing();
    stroke?.cancel();
    stroke = undefined;
    mode.set(null);
  };
  const reset = () => {
    stroke?.cancel();
    stroke = undefined;
    mode.set(null);
    suppressPress = false;
    firstDown = undefined;
    rows.dismiss();
  };
  effect(() => {
    if (!selection.editing() || selection.busy()) untracked(reset);
  });
  const apply = (keys: string[]) => {
    if (!selection.editing()) return begin(keys);
    for (const key of keys) {
      if (selection.selectable(key) && !selection.checked(key)) selection.toggle(key);
    }
  };
  return {
    refs,
    ...rows,
    editingLayout,
    multi: () => mode() !== null,
    resetGestures: reset,
    scroll: (y: number) => stroke?.scroll(y),
    layout: () => stroke?.layout(),
    cancelStroke,
    suppressPress: ({ clickCount, pagePosition }: PressEvent) =>
      clickCount > 0 &&
      (suppressPress ||
        (firstDown !== undefined && Math.abs(pagePosition.x - firstDown.x) > swipeThreshold)),
    capture(key: string, { touches, timestamp, changedTouches }: GestureResponderEvent) {
      if (touches.length === 1) {
        firstDown = { timestamp, x: touches[0].pageX };
        suppressPress = false;
        cancelStroke();
        return false;
      }
      suppressPress = true;
      rows.dismiss();
      // A second finger resting on an existing scroll or held preview is not a stroke.
      if (
        changedTouches.length !== 2 &&
        (firstDown === undefined || timestamp - firstDown.timestamp > 180)
      )
        return false;
      firstDown = undefined;
      const size = windowSize();
      const target = viewport();
      if (touches.length !== 2 || !target || selection.busy()) return false;
      const radius = Math.ceil(size.height / rowMinHeight) + 1;
      const at = visible().indexOf(key);
      if (at < 0) return false;
      const keys = catalogKeyWindow(at, visible);
      const nearby = nearbyRows(at, radius, (index) => {
        const key = keys.key(index);
        const view = key === undefined ? undefined : refs.get(key);
        if (view) return { key, view };
      });
      const next = scrollingSelectionStroke(
        touches,
        size.width,
        target,
        (center) => nearby(keys.center(center)),
        () => !selection.busy(),
        apply,
      );
      if (!next) return false;
      stroke?.cancel();
      stroke = next;
      mode.set(selection.editing() ? 'extending' : 'starting');
      return true;
    },
    move({ touches }: GestureResponderEvent) {
      stroke?.move(touches);
    },
  };
}

// Match the first request the user will see in Pending (newest first).
const latestRequest = computed(() => {
  const byChat = new Map<string, InboxItem>();
  for (const item of allInboxItems()) {
    const key = item.rootId + '::' + item.sessionId;
    if (!byChat.has(key)) byChat.set(key, item);
  }
  return byChat;
});

function SessionRow(props: {
  highlighted: () => string | undefined;
  selection: ChatSelection & ReturnType<typeof rowGestures>;
  pointerRow: Signal<string | undefined>;
  item: ScopedSession;
  divider: boolean;
  onOpen: (item: ScopedSession) => void;
  onDelete: (item: ScopedSession) => void;
  onRequestRename: (item: ScopedSession) => void;
}) {
  const s = () => props.item.session;
  const selection = props.selection;
  const checked = computed(() => selection.checked(props.item.key));
  const unavailable = computed(() => selection.editing() && !selection.selectable(props.item.key));
  const disabled = () => unavailable() || selection.busy();
  const workerRunning = () => s().activity === 'idle' && s().hasActiveChildren;
  const workspaceName = () => s().workspace?.path?.split(/[\\/]/).filter(Boolean).pop() || '';
  const showComputer = () =>
    savedHosts().length > 1 &&
    (selectedScopeRootId() === null || selection.editing() || showingArchivedSessions());
  const attribution = () =>
    [s().homeRoomTitle, showComputer() ? props.item.hostName : '', workspaceName()]
      .filter(Boolean)
      .join(' · ');

  const members = signal<RoomMember[]>([]);
  const draftLabel = computed(() => {
    if (s().incognito) return;
    const text = offlineHost(hostById(props.item.rootId))?.chats.find(
      (c) => c.sessionId === s().id,
    )?.draft;
    return text && tr('[Draft] {text}', { text });
  });
  const memberSummary = () =>
    members()
      .map((member) => member.title)
      .join(', ');
  const roomId = computed(() => (s().kind === 'room' ? s().id : null));
  const rootId = computed(() => props.item.rootId);
  const generation = computed(() => activeHostInfo(rootId())?.generation);
  const pending = computed(() => {
    if (s().activity !== 'waiting' || hostInboxSync(props.item.rootId).kind !== 'idle') return;
    const item = latestRequest().get(props.item.key);
    if (item && item.generation === generation()) return item;
  });
  const pendingLabel = () => {
    const item = pending();
    return item ? interactionBadge(item.summary.kind) : tr('Pending');
  };
  const prompt = computed(() => {
    const item = pending();
    if (!item || item.incognito || s().incognito || selection.editingLayout()) return;
    return interactionTitle(item.record?.request, '');
  });
  effect(() => {
    const id = roomId();
    members.set([]);
    if (!id || generation() === undefined) return;
    let cancelled = false;
    cleanup(() => {
      cancelled = true;
    });
    void readRoom(rootId(), id)
      .then(({ members: value }) => {
        if (!cancelled) members.set(value);
      })
      .catch((cause) => {
        if (!cancelled) console.warn('Room members unavailable', cause);
      });
  });

  const workActionBusy = signal(false);
  const workMatch = computed(() => hostBakaWorkItemForSession(rootId(), s().id));
  const manualMode = () => {
    const match = workMatch();
    return !!match && showManualBadge(match.item, match.availability.hasActiveMember);
  };
  const adoptable = computed(() =>
    canAdoptSession({
      session: s(),
      isBaka: isKnownHostBakaSession(rootId(), s().id),
      hasBaka: hostBakaWorkItems(rootId())?.sessionId != null,
      managed: !!workMatch(),
      online: generation() !== undefined,
    }),
  );
  const workMenu = computed(() => {
    const match = workMatch();
    if (!match || s().archived) return { items: [], lookup: new Map() };
    return bakaWorkActionMenuItems(
      match.item,
      activeHostInfo(match.managerRootId)?.generation,
      { rootId: rootId(), sessionId: s().id },
      workActionBusy(),
      undefined,
      match.availability,
    );
  });

  // UIKit can deliver a selection after dismissal, when the mounted row has already changed.
  const actionId = (action: 'archive' | 'restore' | 'delete' | 'adopt') =>
    `${action}:${s().revision}:${generation()}`;
  const archiveId = () => actionId(s().archived ? 'restore' : 'archive');
  const adoptId = () => actionId('adopt');
  const actions = computed(() => {
    const { archived, pinned } = s();
    const items = archived
      ? [{ id: archiveId(), label: tr('Restore'), icon: 'arrow.uturn.backward' }]
      : [
          ...(adoptable()
            ? [
                {
                  id: adoptId(),
                  label: tr('Hand to Baka'),
                  icon: 'arrow.turn.up.right',
                  disabled: workActionBusy(),
                },
              ]
            : []),
          ...workMenu().items,
          {
            id: 'pin',
            label: pinned ? tr('Unpin') : tr('Pin'),
            icon: pinned ? 'pin.slash' : 'pin',
          },
          { id: 'rename', label: tr('Rename'), icon: 'pencil' },
          { id: archiveId(), label: tr('Archive'), icon: 'archivebox' },
        ];
    return [
      ...items,
      { id: actionId('delete'), label: tr('Delete'), icon: 'trash', destructive: true },
    ];
  });

  const selectAction = (id: string) => {
    selection.dismiss();
    if (selection.editing() || selection.busy() || selection.multi()) return;
    if (id === 'pin') void togglePinSession(props.item);
    else if (id === 'rename') props.onRequestRename(props.item);
    else if (id === actionId('delete')) props.onDelete(props.item);
    else if (id === archiveId()) void changeSessionArchive(props.item, generation());
    else if (id === adoptId()) {
      if (workActionBusy()) return;
      const epoch = generation();
      workActionBusy.set(true);
      void changeHostBakaWorkItem(
        rootId(),
        { kind: 'adopt', rootId: rootId(), sessionId: s().id, mode: 'delegated' },
        epoch,
      )
        .catch((cause) => showToast(cause instanceof Error ? cause.message : String(cause)))
        .finally(() => workActionBusy.set(false));
    } else if (workMenu().lookup.has(id)) {
      const match = workMatch();
      const action = workMenu().lookup.get(id)!;
      if (!match || workActionBusy()) return;
      workActionBusy.set(true);
      void performBakaWorkAction(
        match.managerRootId,
        activeHostInfo(match.managerRootId)?.generation,
        action,
      ).finally(() => workActionBusy.set(false));
    } else showToast(tr('Refresh and try again.'));
  };

  const muted = () => s().kind === 'room' && s().muted === true;
  const roomUnreadCount = () => (s().kind === 'room' ? (s().unreadCount ?? 0) : 0);
  const numericUnread = () =>
    s().kind === 'room' &&
    s().activity !== 'waiting' &&
    unread(props.item) &&
    !muted() &&
    roomUnreadCount() > 0;
  const statusKind = () => {
    if (s().activity === 'waiting') return 'waiting' as const;
    if (unread(props.item) && !numericUnread())
      return s().kind === 'room' ? ('roomUnread' as const) : ('unread' as const);
    return null;
  };

  const highlighted = computed(() => props.highlighted() === props.item.key);
  const hovered = signal<boolean | undefined>(undefined);
  const showMenu = () =>
    hovered() ||
    (hovered() === false && props.pointerRow() === props.item.key && inputModality() === 'pointer');
  let row: ViewRef | undefined;
  if (iPad) {
    effect(() => {
      if (highlighted()) row?.reveal({ vertical: 'nearest', animated: false });
    });
  }

  const canPreview = computed(() => previewGeneration(props.item) !== undefined);
  // null: closed; zero: under the finger or returning; signed width: revealed.
  const reveal = signal<number | null>(null);
  const sliding = () => reveal() !== null;
  let previousSide = 0;
  const offset = createAnimatedValue(0);
  const translation = computed(() => {
    const range = [-2 * actionWidth, s().archived ? 0 : actionWidth];
    return offset.interpolate({ inputRange: range, outputRange: range, extrapolate: 'clamp' });
  });
  const panDisabled = () => selection.editing() || selection.busy();
  const menuDisabled = () => selection.multi() || panDisabled() || sliding();
  const settle = (target: number, velocity = 0) => {
    reveal.set(target);
    if (reduceMotion()) {
      offset.set(target);
      if (!target) reveal.set(null);
      return;
    }
    void offset
      .spring(target, {
        velocity: Math.max(-600, Math.min(600, velocity)),
        stiffness: 400,
        damping: 40,
      })
      .then(({ finished }) => {
        if (finished && !target) reveal.set(null);
      });
  };
  const hide = () => settle(0);
  const actionStyle = {
    width: actionWidth,
    alignItems: 'center',
    justifyContent: 'center',
  } as const;
  const key = props.item.key;
  cleanup(() => {
    selection.refs.delete(key);
    selection.forget(hide);
  });
  const preview = signal({ visible: false, revision: 0 });
  const previewVisible = computed(() => preview().visible);
  const hidePreview = () => preview.update((state) => updateMenuPreview(state, 'hide'));
  const rowTrigger = (
    <View
      role="button"
      accessibilityLabel={[
        tr('Conversation: {title}', { title: s().title }),
        workMatch() && 'Baka',
        manualMode() && tr('Manual'),
        s().activity === 'waiting' && pendingLabel(),
        prompt(),
        unread(props.item) &&
          (numericUnread()
            ? tr('{count} unread', { count: formatCount(roomUnreadCount()) })
            : tr('Unread')),
        muted() && tr('Muted'),
        selection.editing() && s().kind === 'room' && tr('Room'),
        (selection.editing() || showComputer()) && props.item.hostName,
        unavailable() &&
          (generation() === undefined ? tr('Computer is offline') : tr('Unavailable')),
      ]
        .filter(Boolean)
        .join(', ')}
      accessibilityState={{
        selected: checked() || highlighted(),
        disabled: disabled(),
      }}
      accessibilityActions={selection.editing() ? [] : enabledAccessibilityActions(actions())}
      onAccessibilityAction={({ actionName }) => selectAction(actionName)}
      onPress={(event) => {
        if (disabled() || selection.suppressPress(event) || selection.dismiss()) return;
        if (selection.editing()) selection.toggle(props.item.key);
        else props.onOpen(props.item);
      }}
      class={
        disabled()
          ? undefined
          : `active:bg-row-pressed transition-colors duration-${motion.release} motion-reduce:transition-none`
      }
      style={{
        minHeight: rowMinHeight,
        paddingHorizontal: 16,
        paddingVertical: 12,
        flexDirection: 'row',
        alignItems: 'center',
        gap: 12,
        backgroundColor: highlighted()
          ? token('primary-tint')
          : hovered() && !disabled()
            ? token('row-pressed')
            : undefined,
      }}
    >
      <If when={selection.editingLayout()}>
        <View
          accessibilityElementsHidden
          style={{ width: 24, height: 24, alignItems: 'center', justifyContent: 'center' }}
        >
          <If
            when={!unavailable()}
            else={<View style={{ width: 12, height: 2, backgroundColor: token('glass-muted') }} />}
          >
            <View
              class={`transition-colors duration-${motion.release} motion-reduce:transition-none`}
              style={{
                width: 24,
                height: 24,
                borderRadius: spacing.pillRadius,
                borderWidth: 2,
                borderColor: token(checked() ? 'glass-accent' : 'glass-muted'),
                backgroundColor: checked() ? token('glass-accent') : 'transparent',
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <If when={checked()}>
                <Icon name="check" size={18} color={token('glass-primary-fg')} strokeWidth={2.5} />
              </If>
            </View>
          </If>
        </View>
      </If>
      <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 7 }}>
          <If when={statusKind()}>
            <StatusDot kind={statusKind()!} size={8} />
          </If>
          <If when={s().kind === 'room'}>
            <Icon name="users" color={token('muted-foreground')} size={14} />
          </If>
          <If when={workMatch()}>
            <Icon name="baka" color={token('muted-foreground')} size={14} />
          </If>
          <If when={s().activity === 'working' || s().activity === 'waiting' || workerRunning()}>
            <ThinkingMark
              size={14}
              surface="surface"
              state={() => (s().activity === 'waiting' ? 'waiting' : 'working')}
            />
          </If>
          <If when={!s().archived && s().pinned && s().activity === 'idle'}>
            <Icon name="pin" color={token('primary')} size={13} />
          </If>
          <Text
            style={{
              ...type.headline,
              fontSize: 16,
              color: token('foreground'),
              flex: 1,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {s().title}
          </Text>
          <If when={s().updatedAt > 0}>
            <Text
              style={{
                ...type.caption,
                fontVariant: ['tabular-nums'],
                color: token('muted-foreground'),
              }}
            >
              {formatRelativeTime(s().updatedAt)}
            </Text>
          </If>
          <If when={numericUnread()}>
            <View
              style={{
                minWidth: 18,
                height: 18,
                paddingHorizontal: 5,
                borderRadius: 9,
                backgroundColor: token('glass-destructive'),
                alignItems: 'center',
                justifyContent: 'center',
              }}
            >
              <Text
                style={{
                  ...type.caption,
                  fontSize: 11,
                  lineHeight: 14,
                  fontWeight: '600',
                  color: token('glass-primary-fg'),
                  fontVariant: ['tabular-nums'],
                }}
              >
                {roomUnreadCount() > 99 ? '99+' : String(roomUnreadCount())}
              </Text>
            </View>
          </If>
        </View>

        <View style={{ flexDirection: 'row', alignItems: 'center', gap: 6 }}>
          <If when={showComputer()}>
            <Icon name="laptop" color={token('muted-foreground')} size={13} />
          </If>
          <Text
            style={{
              ...type.footnote,
              color: token('muted-foreground'),
              flex: 1,
              numberOfLines: 1,
              textOverflow: 'ellipsis',
            }}
          >
            {[
              draftLabel(),
              platform.os !== 'ios' && unavailable() && generation() === undefined && tr('Offline'),
              attribution(),
              memberSummary(),
            ]
              .filter(Boolean)
              .join(' · ')}
          </Text>
          <If when={s().activity === 'waiting'}>
            <Text style={{ ...type.caption, fontWeight: '600', color: token('warning-ink') }}>
              {pendingLabel()}
            </Text>
          </If>
          <If when={s().activity === 'working' || workerRunning()}>
            <ShimmerText
              text={workerRunning() ? tr('Subagents') + ' · ' + tr('Running') : tr('Running')}
              style={type.caption}
              surface="surface"
            />
          </If>
          <If when={manualMode()}>
            <Text style={{ ...type.caption, color: token('muted-foreground') }}>
              {tr('Manual')}
            </Text>
          </If>
          <If when={muted()}>
            <Icon name="mute" color={token('muted-foreground')} size={13} />
          </If>
          <If when={s().kind === 'room' && s().activity === 'idle'}>
            <Text style={{ ...type.caption, color: token('primary') }}>{tr('Room')}</Text>
          </If>
        </View>
        <If when={prompt()}>
          <Text
            style={{
              ...type.subheadline,
              color: token('foreground'),
              numberOfLines: 2,
              textOverflow: 'ellipsis',
            }}
          >
            {prompt()}
          </Text>
        </If>
      </View>

      <If when={!selection.editingLayout()}>
        <Icon
          name={checked() ? 'check' : 'chevronRight'}
          color={
            checked()
              ? token('primary')
              : showMenu() && !menuDisabled()
                ? 'transparent'
                : token('tertiary-foreground')
          }
          size={16}
          strokeWidth={2.1}
        />
      </If>
    </View>
  );

  return (
    <View
      ref={(ref) => (row = ref)}
      onMouseEnter={
        iPad
          ? () => {
              hovered.set(true);
              props.pointerRow.set(props.item.key);
            }
          : undefined
      }
      onMouseLeave={iPad ? () => hovered.set(false) : undefined}
    >
      <View
        ref={(ref) => selection.refs.set(key, ref)}
        class="overflow-hidden"
        onStartShouldSetResponderCapture={(event) => selection.capture(key, event)}
        onResponderGrant={() => true}
        onResponderMove={selection.move}
        onResponderStart={({ touches }) => {
          if (touches.length !== 2) selection.cancelStroke();
        }}
        onResponderEnd={selection.cancelStroke}
        onResponderReject={selection.cancelStroke}
        onResponderTerminate={selection.cancelStroke}
        onResponderTerminationRequest={() => false}
      >
        <If when={sliding()}>
          <If when={!s().archived}>
            <Button
              disabled={(reveal() ?? 0) <= 0}
              activeStyle={{ opacity: 0.65 }}
              disabledStyle={{ opacity: 1 }}
              accessibilityElementsHidden={(reveal() ?? 0) <= 0}
              accessibilityLabel={s().pinned ? tr('Unpin') : tr('Pin')}
              onPress={() => selectAction('pin')}
              style={{
                ...actionStyle,
                position: 'absolute',
                left: 0,
                top: 0,
                bottom: 0,
                backgroundColor: token('warning-tint'),
              }}
            >
              <Icon name="pin" size={20} color={token('warning-ink')} />
            </Button>
          </If>
          <View
            accessibilityElementsHidden={(reveal() ?? 0) >= 0}
            class="absolute right-0 top-0 bottom-0 flex-row"
          >
            <MenuButton
              disabled={(reveal() ?? 0) >= 0}
              accessibilityLabel={tr('More') + ' · ' + s().title}
              items={actions()}
              onSelect={({ id }) => selectAction(id)}
              style={{ ...actionStyle, backgroundColor: token('surface-muted') }}
            >
              <Icon name="more" size={20} color={token('foreground')} />
            </MenuButton>
            <Button
              disabled={(reveal() ?? 0) >= 0}
              activeStyle={{ opacity: 0.65 }}
              disabledStyle={{ opacity: 1 }}
              accessibilityLabel={s().archived ? tr('Restore') : tr('Archive')}
              onPress={() => selectAction(archiveId())}
              style={{ ...actionStyle, backgroundColor: token('glass-accent') }}
            >
              <Icon
                name={s().archived ? 'restore' : 'archive'}
                size={20}
                color={token('glass-primary-fg')}
              />
            </Button>
          </View>
        </If>
        <View
          style={{ pointerEvents: 'box-none' }}
          pan={panDisabled() ? undefined : { x: offset }}
          panActivation={{
            activeOffsetX: swipeThreshold,
            failOffsetY: 8,
            swipeX: { min: -2 * actionWidth, max: s().archived ? 0 : actionWidth, inset: 8 },
          }}
          onPanStart={
            panDisabled()
              ? undefined
              : () => {
                  hidePreview();
                  previousSide = reveal() ?? 0;
                  selection.reveal(hide);
                  reveal.set(0);
                }
          }
          onPanEnd={
            panDisabled()
              ? undefined
              : ({ cancelled, value, velocity }) => {
                  if (reveal() !== 0) return;
                  const x = value!.x!;
                  const target = cancelled ? 0 : revealOffset(x, s().archived);
                  if (!target) selection.forget(hide);
                  if (x === 0) {
                    reveal.set(null);
                    return;
                  }
                  if (target && previousSide !== target) hapticSelection();
                  settle(target, velocity.x);
                }
          }
        >
          <View
            style={{
              backgroundColor: token('surface'),
              transform: [{ translateX: translation() }],
            }}
          >
            <ContextMenu
              disabled={menuDisabled()}
              preview={
                !canPreview() ? undefined : (
                  <ChatPreview
                    item={props.item}
                    visible={previewVisible() && !menuDisabled()}
                    members={members()}
                    showComputer={showComputer()}
                    onUpdate={() => preview.update((state) => updateMenuPreview(state, 'refresh'))}
                    onDispose={hidePreview}
                  />
                )
              }
              previewRevision={preview().revision}
              onPreviewShow={() => preview.update((state) => updateMenuPreview(state, 'show'))}
              onPreviewHide={hidePreview}
              onPreviewPress={() => {
                if (!menuDisabled()) props.onOpen(props.item);
              }}
              title={s().title}
              items={actions()}
              onSelect={({ id }) => selectAction(id)}
              trigger={rowTrigger}
            />
          </View>
        </View>
      </View>
      {/* Keep the native menu anchor alive when the pointer moves into its popup. */}
      <If when={hovered() !== undefined && !menuDisabled()}>
        <MenuButton
          accessibilityLabel={tr('More') + ' · ' + s().title}
          accessibilityElementsHidden={!showMenu()}
          title={s().title}
          items={actions()}
          onSelect={({ id }) => selectAction(id)}
          style={{
            position: 'absolute',
            end: 2,
            top: '50%',
            marginTop: -22,
            width: 44,
            height: 44,
            alignItems: 'center',
            justifyContent: 'center',
            borderRadius: spacing.pillRadius,
            opacity: showMenu() ? 1 : 0,
            pointerEvents: showMenu() ? 'auto' : 'none',
          }}
        >
          <Icon name="more" color={token('primary')} size={20} />
        </MenuButton>
      </If>
      <If when={props.divider}>
        <GroupDivider inset={16} />
      </If>
    </View>
  );
}

function BakaReadMenu(props: {
  baka: ReturnType<typeof scopedBakas>[number];
  children: JSX.Element;
}) {
  const target = computed(() => bakaReadTarget(props.baka));
  const busy = signal(false);
  const markRead = async (id: string) => {
    if (busy()) return;
    const current = scopedBakas().find(({ host }) => host.rootId === props.baka.host.rootId);
    const read = current && bakaReadTarget(current);
    // A native menu can outlive a reconnect, Baka replacement or either unread tail.
    if (!read || id !== JSON.stringify(read)) return showToast(tr('Refresh and try again.'));
    busy.set(true);
    try {
      await markHostBakaRead(read);
    } catch (cause) {
      console.warn('Could not mark Baka as read', cause);
      showToast(tr('Could not mark conversations as read.'));
    } finally {
      busy.set(false);
    }
  };
  return (
    <ContextMenu
      disabled={!target() || busy()}
      items={
        target()
          ? [{ id: JSON.stringify(target()), label: tr('Mark as read'), icon: 'envelope.open' }]
          : []
      }
      onSelect={({ id }) => void markRead(id)}
      trigger={props.children}
    />
  );
}

function unread(item: ScopedSession) {
  return isUnreadChat(item.session);
}

function projectPreview(items: readonly ScopedSession[], project?: ProjectDisclosure) {
  if (!project?.limited || items.length <= projectPreviewLimit) return items;
  return items.filter((item, index) => index < projectPreviewLimit || unread(item));
}

function SessionSection(props: {
  highlighted: () => string | undefined;
  selection: ChatSelection & ReturnType<typeof rowGestures>;
  pointerRow: Signal<string | undefined>;
  title: string;
  items: readonly ScopedSession[];
  project?: ProjectDisclosure;
  headerTrailing?: JSX.Element;
  onOpen: (item: ScopedSession) => void;
  onDelete: (item: ScopedSession) => void;
  onRequestRename: (item: ScopedSession) => void;
}) {
  const closed = computed(() => props.project?.collapsed() ?? false);
  const expanded = computed(() => props.project?.expanded() ?? false);
  const hiddenUnread = computed(() => closed() && props.items.some(unread));
  const preview = computed(() => projectPreview(props.items, props.project));
  const visible = () => (expanded() ? props.items : preview());
  const hidden = () => props.items.length - preview().length;
  const action = () =>
    expanded() ? tr('Back to preview') : tr('Show {count} more', { count: formatCount(hidden()) });
  return (
    <If when={props.items.length > 0}>
      <If when={props.project}>
        {(state) => (
          <Button
            accessibilityLabel={
              hiddenUnread() ? `${props.title} · ${tr('Has unread chats')}` : props.title
            }
            accessibilityState={{ expanded: !closed() }}
            onPress={() => {
              props.selection.dismiss();
              state().toggleGroup();
            }}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              minHeight: spacing.rowMinHeight,
              marginHorizontal: spacing.pageX,
              paddingHorizontal: 16,
              paddingVertical: 8,
              marginBottom: closed() ? spacing.sectionGap : 6,
              borderRadius: spacing.controlRadius,
            }}
          >
            <Text
              style={{
                ...type.footnote,
                fontWeight: '500',
                color: token('muted-foreground'),
                flex: 1,
                minWidth: 0,
              }}
            >
              {props.title}
            </Text>
            <If when={hiddenUnread()}>
              <StatusDot kind="unread" size={7} />
            </If>
            <Icon
              name={closed() ? 'chevronRight' : 'chevronDown'}
              color={token('muted-foreground')}
              size={16}
            />
          </Button>
        )}
      </If>
      <If when={!closed()}>
        <InsetGroup
          header={props.project ? undefined : props.title}
          headerTrailing={props.headerTrailing}
        >
          <Each of={visible()} key={(item) => item.key}>
            {(item, index) => (
              <SessionRow
                highlighted={props.highlighted}
                selection={props.selection}
                pointerRow={props.pointerRow}
                item={item()}
                divider={index() < visible().length - 1}
                onOpen={props.onOpen}
                onDelete={props.onDelete}
                onRequestRename={props.onRequestRename}
              />
            )}
          </Each>
          <If when={hidden() > 0 ? props.project : undefined}>
            {(state) => (
              <>
                <GroupDivider />
                <Button
                  accessibilityLabel={`${action()} · ${props.title}`}
                  accessibilityState={{ expanded: expanded() }}
                  onPress={() => {
                    props.selection.dismiss();
                    state().togglePreview();
                  }}
                  style={{
                    minHeight: spacing.rowMinHeight,
                    paddingHorizontal: 16,
                    paddingVertical: 8,
                    justifyContent: 'center',
                    alignItems: 'center',
                  }}
                >
                  <Text style={{ ...type.footnote, color: token('primary'), textAlign: 'center' }}>
                    {action()}
                  </Text>
                </Button>
              </>
            )}
          </If>
        </InsetGroup>
      </If>
    </If>
  );
}

export const canCompose = () =>
  connectedHosts().some(
    (c) =>
      hasAgentEndpoint(c.connection) &&
      (selectedScopeRootId() === null || c.host.rootId === selectedScopeRootId()),
  );

function CatalogSearchControl(props: { onRef: (ref: NativeComponentRef | undefined) => void }) {
  cleanup(() => props.onRef(undefined));
  // UIKit owns marked text. Only seed the field on mount or explicitly clear it.
  const initialQuery = signal<string | undefined>(untracked(sessionSearchQuery));
  effect(() => {
    if (!sessionSearchQuery()) initialQuery.set('');
  });
  return (
    <CatalogSearch
      ref={props.onRef}
      style={{ position: 'absolute', width: 0, height: 0 }}
      initialQuery={initialQuery()}
      placeholder={tr('Search chats or projects')}
      onQuery={({ value }) => {
        if (value) initialQuery.set(undefined);
        setSessionSearchQuery(value);
      }}
    />
  );
}

export type ChatListRows = {
  visible: () => Iterable<ScopedSession>;
  hasRunning: (key: string) => boolean;
};

export function ChatListScreen(props: {
  onOpenLocal: (ref: LocalRef) => void;
  hasBakaTab: boolean;
  active: () => boolean;
  bottomPadding: number;
  selectedChats: Signal<Selection | null>;
  onNewChat: () => void;
  covered: boolean;
  registerRows(rows: ChatListRows): () => void;
  onOpenMirror(rootId?: string): void;
  onOpenJoinedRoom(room: JoinedRoom, computer: RoomComputer, generation: number): void;
  onOpenSession: (item: ScopedSession, stillSelected?: () => boolean) => void;
}) {
  const confirmingDelete = signal(false);
  const joiningRoom = signal(false);
  const renameLayout = sheetInsets();
  const renamingItem = signal<ScopedSession | null>(null);
  const renameValue = signal('');
  const renamingBusy = signal(false);

  const category = signal<Category>('all');
  // NavPage can report its header inset before the first scroll offset.
  // Start below every sticky threshold with a value that stays finite in f32.
  const catalogOffset =
    platform.os === 'ios' ? undefined : createAnimatedValue(-Number.MAX_SAFE_INTEGER);
  let viewport: StrokeViewport | undefined;
  let catalogSearch: NativeComponentRef | undefined;
  const positions = new Map<Category, number>();
  const unreadView = () =>
    platform.os === 'ios' && category() === 'unread' && !showingArchivedSessions();
  const inbox = watchUnreadChats(unreadView, props.active);
  const projects = createChatProjects(inbox.rows, unreadView);
  const canPage = () => !unreadView() && canLoadMoreSessions();
  const listScope = computed(() =>
    JSON.stringify([
      selectedScopeRootId(),
      showingArchivedSessions(),
      sessionSearchQuery(),
      projects.selectionKey(),
    ]),
  );
  const catalogScope = computed(() => JSON.stringify([listScope(), category()]));
  const positionScope = computed(() =>
    JSON.stringify([
      selectedScopeRootId(),
      showingArchivedSessions(),
      projects.selectionKey(),
      category(),
    ]),
  );
  const pagingScope = computed(() =>
    JSON.stringify([
      catalogScope(),
      connectedHosts().map(({ host, connection }) => [host.rootId, connection.generation]),
    ]),
  );
  const pager = catalogPager(pagingScope, canPage, loadMoreSessions);
  let selectionEpoch = 0;
  effect(() => {
    listScope();
    positions.clear();
  });
  cleanup(() => {
    selectionEpoch++;
    setCatalogBrowsing(false);
  });
  const openRow = (item: ScopedSession) => {
    const epoch = selectionEpoch;
    props.onOpenSession(item, () => selectionEpoch === epoch);
  };
  const searchAvailable = () =>
    platform.os === 'ios' &&
    !selection.editingLayout() &&
    !props.covered &&
    !renamingItem() &&
    !projects.open() &&
    !joiningRoom() &&
    !confirmingDelete();
  const matches = resource(
    () => {
      const query = sessionSearchQuery().trim();
      if (!query || showingArchivedSessions()) return;
      return {
        query,
        hosts: scopedHosts().filter(({ rootId }) => hasAgentEndpoint(activeHostInfo(rootId))),
      };
    },
    async ({ query, hosts }) => {
      const results = await Promise.all(
        hosts.map(async ({ rootId, hostName }) => {
          try {
            const sessions = await findRoomAgents(
              rootId,
              query,
              activeHostInfo(rootId)!.generation,
            );
            return {
              rootId,
              error: undefined,
              rows: sessions.map((session) => ({
                rootId,
                hostName,
                session,
                key: rootId + '::' + session.id,
              })),
            };
          } catch (cause) {
            return {
              rootId,
              error: cause instanceof Error ? cause.message : String(cause),
              rows: [],
            };
          }
        }),
      );
      return {
        rows: results.flatMap(({ rows }) => rows),
        errors: Object.fromEntries(
          results.flatMap(({ rootId, error }) => (error === undefined ? [] : [[rootId, error]])),
        ),
      };
    },
  );
  const noticeErrors = (rootId: string) => {
    const searchError =
      sessionSearchQuery().trim() && matches.state() === 'ready'
        ? matches()!.errors[rootId]
        : undefined;
    const room = scopedJoinedRooms().find((group) => group.rootId === rootId);
    return {
      joinedRooms: room && 'error' in room ? room.error : undefined,
      search: searchError,
    };
  };
  const filtered = computed(() => {
    const rows = filteredSessions(inbox.rows(), (item) => {
      const group = projects.projectFor(item.session);
      return group && projects.title(group);
    });
    if (showingArchivedSessions()) return rows;
    const agents = sessionSearchQuery().trim()
      ? matches.state() === 'ready'
        ? matches()!.rows
        : []
      : scopedHosts().flatMap(({ rootId, hostName }) =>
          waitingRoomAgents(rootId).map((session) => ({
            rootId,
            hostName,
            session,
            key: rootId + '::' + session.id,
          })),
        );
    const combined = includeRoomAgents(rows, agents);
    return unreadView()
      ? combined.filter(({ rootId, session }) => {
          const host = activeHostInfo(rootId);
          return (
            !isKnownHostBakaSession(rootId, session.id) &&
            !(session.hasUnread && host && !hasAgentEndpoint(host))
          );
        })
      : combined;
  });
  const sections = computed(() => {
    const result: Record<ReturnType<typeof chatSection>, ScopedSession[]> = {
      attention: [],
      working: [],
      pinned: [],
      recent: [],
    };
    const project = projects.selected();
    const grouped = projects.grouped();
    const byProject = new Map<string, { group: LogicalProjectGroup; items: ScopedSession[] }>();
    const selected = category();
    const searching = !!sessionSearchQuery().trim();
    const counts = { attention: 0, unread: 0 };
    for (const item of filtered()) {
      const group = grouped || project ? projects.projectFor(item.session) : undefined;
      if (project && group?.key !== project.key) continue;
      const tabs = chatTabMembership(
        item.session,
        searching,
        activeHostBakaSessionId(item.rootId),
        hostBakaWorkItemForSession(item.rootId, item.session.id),
      );
      if (tabs.attention) counts.attention++;
      if (tabs.unread) counts.unread++;
      if (!tabs[selected]) continue;
      const section = chatSection(item);
      if (group && grouped && section === 'recent') {
        const bucket = byProject.get(group.key);
        if (bucket) bucket.items.push(item);
        else byProject.set(group.key, { group, items: [item] });
      } else {
        result[section].push(item);
      }
    }
    return { ...result, counts, projects: [...byProject.values()] };
  });
  const firstSection = () => {
    const { attention, working, pinned, projects: groups } = sections();
    if (attention.length) return 'attention';
    if (working.length) return 'working';
    if (pinned.length) return 'pinned';
    return groups.length ? 'project:' + groups[0].group.key : 'recent';
  };
  const disclosure = (group: LogicalProjectGroup) =>
    category() === 'unread' || sessionSearchQuery().trim() ? undefined : projects.disclosure(group);
  function* visibleRows() {
    const { attention, working, pinned, recent, projects: groups } = sections();
    yield* attention;
    yield* working;
    yield* pinned;
    for (const { group, items } of groups) {
      const state = disclosure(group);
      if (state?.collapsed()) continue;
      yield* state?.expanded() ? items : projectPreview(items, state);
    }
    yield* recent;
  }
  cleanup(
    props.registerRows({
      visible: visibleRows,
      hasRunning: (key) => sections().working.some((item) => item.key === key),
    }),
  );
  const visibleRoots = computed(() => {
    const roots = new Set<string>();
    for (const row of visibleRows()) roots.add(row.rootId);
    return roots;
  });
  const visibleKeys = computed(() => Array.from(visibleRows(), ({ key }) => key));
  const choices = (limit?: number) => {
    const generations = new Map(
      connectedHosts()
        .filter(({ connection }) => hasAgentEndpoint(connection))
        .map(({ host, connection }) => [host.rootId, connection.generation]),
    );
    return selectableChats(visibleRows(), generations, showingArchivedSessions(), limit);
  };
  const removal = signal<{
    title: string;
    description: string;
    count: number;
    resolve: (keep?: boolean) => void;
  }>();
  const settleRemoval = (keep?: boolean) => {
    removal()?.resolve(keep);
    removal.set(undefined);
  };
  cleanup(() => settleRemoval());
  const confirmDelete = async (
    title: string,
    description: string,
    items: {
      key: string;
      rootId: string;
      generation: number;
      session: { kind: string; id: string };
    }[],
  ): Promise<RemovalChoice> => {
    const rooms = items.filter(({ session }) => session.kind === 'room');
    try {
      const previews = await Promise.all(
        rooms.map(async ({ key, rootId, generation, session }) => {
          const result = await manageRoom(rootId, generation, session.id, {
            kind: 'preview_removal',
          });
          if (result.kind !== 'removal_preview') throw new Error(tr('Refresh and try again.'));
          return { key, ...result };
        }),
      );
      if (!props.active()) return;
      const { count, people, confirm } = roomRemovalPlan(previews);
      if (people)
        description +=
          '\n' + tr('Others collaborating in this room ({count})', { count: formatCount(people) });
      if (count) {
        const keep = await new Promise<boolean | undefined>((resolve) =>
          removal.set({ title, description, count, resolve }),
        );
        return keep === undefined ? undefined : confirm(keep);
      }
      const { action } = await AlertDialog.show({
        title,
        description,
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'delete', label: tr('Delete'), role: 'destructive' },
        ],
      });
      return action === 'delete' ? confirm(false) : undefined;
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
      return;
    }
  };
  const batch = createChatSelection(
    props.selectedChats,
    choices,
    props.active,
    () => selectionEpoch,
    confirmDelete,
  );
  const begin = (keys?: string[]) => {
    if (batch.begin(keys)) selectionEpoch++;
  };
  const selection = {
    ...batch,
    ...rowGestures(batch, () => viewport, visibleKeys, begin),
  };
  cleanup(selection.resetGestures);
  effect(() => {
    if (!selection.multi()) return;
    visibleKeys();
    untracked(selection.layout);
  });
  effect(() => {
    catalogScope();
    selection.resetGestures();
    props.active();
    selectionEpoch++;
    selection.reset();
  });
  const highlighted = signal<string | undefined>(undefined);
  const pointerRow = signal<string | undefined>(undefined);
  const clearHighlight = () => highlighted.set(undefined);
  const shortcutsEnabled = () =>
    props.active() &&
    lifecycle() === 'active' &&
    !projects.open() &&
    !joiningRoom() &&
    !confirmingDelete() &&
    !props.covered &&
    !renamingItem() &&
    !selection.editing() &&
    !selection.busy();
  const marking = signal(false);
  const unreadGenerations = () =>
    new Map(
      connectedHosts()
        .filter(({ connection }) => hasAgentEndpoint(connection))
        .map(({ host, connection }) => [host.rootId, connection.generation]),
    );
  const canMarkAllRead = () => {
    const generations = unreadGenerations();
    return (
      inbox.ready() &&
      scopedHosts().every(
        ({ rootId }) => !generations.has(rootId) || activeHostBakaSessionId(rootId) !== undefined,
      ) &&
      canMarkUnreadRows(visibleRows(), generations)
    );
  };
  const markAllRead = async () => {
    if (marking() || !unreadView() || !canMarkAllRead()) return;
    const targets = unreadTargets(visibleRows(), unreadGenerations());
    marking.set(true);
    inbox.pause();
    let failed = false;
    try {
      const results = await Promise.all(
        [...targets].map(([rootId, { generation, messages }]) =>
          markSessionsRead(rootId, generation, messages),
        ),
      );
      failed = results.some((ok) => !ok);
      if (failed) showToast(tr('Could not mark conversations as read.'));
    } finally {
      inbox.resume();
      marking.set(false);
    }
  };
  const MarkAllReadButton = () => (
    <If when={unreadView() && !selection.editingLayout() && sections().counts.unread > 0}>
      <Button
        accessibilityLabel={tr('Mark all as read')}
        accessibilityState={{ busy: marking() }}
        disabled={marking() || !canMarkAllRead()}
        disabledStyle={{ opacity: marking() ? 1 : 0.45 }}
        hitSlop={{ top: 13, bottom: 13, left: 4, right: 4 }}
        onPress={() => void markAllRead()}
        style={{ justifyContent: 'center' }}
      >
        <Text style={{ ...type.footnote, color: token('primary'), opacity: marking() ? 0 : 1 }}>
          {tr('Mark all as read')}
        </Text>
        <If when={marking()}>
          <View style={{ position: 'absolute', right: 0, left: 0, alignItems: 'flex-end' }}>
            <ShimmerText text={tr('Loading…')} style={type.footnote} />
          </View>
        </If>
      </Button>
    </If>
  );
  const nextPage = () => {
    if (!canPage()) return;
    selection.dismiss();
    void loadMoreSessions();
  };
  effect(() => {
    if (!shortcutsEnabled() || !canPage()) return;
    return keymap.bind('mod+pagedown', nextPage, { when: 'notEditing' });
  });
  if (iPad) {
    effect(() => {
      if (inputModality() === 'pointer') clearHighlight();
    });
    const move = (step: -1 | 1) => {
      selection.dismiss();
      highlighted.set(adjacentChatKey(visibleRows(), highlighted(), step));
    };
    const focusSearch = () => {
      clearHighlight();
      selection.dismiss();
      catalogSearch?.command('focusSearch');
    };
    effect(() => {
      catalogScope();
      clearHighlight();
      if (!shortcutsEnabled()) return;
      const arrows = { when: 'notEditing', repeat: true } as const;
      cleanup(keymap.bind('up', () => move(-1), arrows));
      cleanup(keymap.bind('down', () => move(1), arrows));
      cleanup(keymap.bind('mod+f', focusSearch, { when: 'notEditing' }));
    });
    effect(() => {
      const key = highlighted();
      if (!key) return;
      for (const item of visibleRows()) if (item.key === key) return;
      clearHighlight();
    });
    effect(() => {
      const key = highlighted();
      if (!key || !shortcutsEnabled()) return;
      cleanup(
        keymap.bind(
          'enter',
          () => {
            for (const item of visibleRows()) {
              if (item.key === key) return openRow(item);
            }
            clearHighlight();
          },
          { when: 'notEditing' },
        ),
      );
      cleanup(keymap.bind('escape', clearHighlight, { when: 'notEditing' }));
    });
  }
  let announcedCount: number | null = null;
  const selectedCount = computed(() => (selection.editing() ? selection.count() : null));
  effect(() => {
    const count = selectedCount();
    if (count === announcedCount) return;
    if (count !== null) {
      if (!props.active() || lifecycle() !== 'active') return;
      announce(tr('{count} selected', { count: formatCount(count) }));
    }
    announcedCount = count;
  });
  const beginSelection = () => {
    selection.dismiss();
    begin();
  };
  const title = () => {
    if (selection.editingLayout()) {
      return tr('{count} selected', { count: formatCount(selection.count()) });
    }
    const archived = showingArchivedSessions();
    if (platform.os === 'ios' && category() !== 'all') {
      const label = tr(categories.find(({ id }) => id === category())!.label);
      return archived ? tr('Archived') + ' · ' + label : label;
    }
    return archived ? tr('Archived') : tr('Chats');
  };
  const scopedComputer = () => {
    return platform.os === 'ios' && savedHosts().length > 1 && selectedScopeRootId()
      ? scopedHosts()[0]?.hostName
      : undefined;
  };
  const bakaStrip = () => savedHosts().length > 1 && selectedScopeRootId() === null;
  const listStatus = computed(() => hostListStatus(scopedHosts()));
  const offlineMirroredHosts = computed(() =>
    serverConfigured() ? scopedHosts().filter(hasOfflineMirror) : [],
  );
  const openBaka = async (rootId: string, hostName: string) => {
    selection.dismiss();
    try {
      props.onOpenSession(await openHostBaka(rootId, hostName));
    } catch (cause) {
      showToast(cause instanceof Error ? cause.message : String(cause));
    }
  };

  const scopeItems = (): ScopePillItem[] => [
    { id: '', label: tr('All') },
    ...savedHosts().map((host) => ({
      id: host.rootId,
      label: host.hostName,
      status: hostStatusKind(host.rootId),
      statusLabel: hostStatusText(host.rootId),
    })),
  ];

  const joinedRows = computed(() => {
    if (
      (category() !== 'room' && category() !== 'all') ||
      projects.selected() ||
      showingArchivedSessions()
    )
      return [];
    const query = sessionSearchQuery().trim().toLowerCase();
    return scopedJoinedRooms().flatMap((group) =>
      'rooms' in group
        ? group.rooms
            .filter((room) => room.title.toLowerCase().includes(query))
            .map((room) => ({
              ...room,
              rootId: group.rootId,
              guestHostName: group.hostName,
              computer: group.computer,
              generation: group.generation,
            }))
        : [],
    );
  });
  const hasAnySessions = () =>
    joinedRows().length > 0 ||
    sections().attention.length > 0 ||
    sections().working.length > 0 ||
    sections().pinned.length > 0 ||
    sections().recent.length > 0 ||
    sections().projects.length > 0;

  const hasFilters = () =>
    !!(category() !== 'all' || sessionSearchQuery().trim() || projects.selected());
  const clearFilters = () => {
    selection.dismiss();
    category.set('all');
    if (projects.selected()) projects.choose(null);
    setSessionSearchQuery('');
  };
  const compactEmpty = () =>
    (platform.os === 'ios' && hasFilters()) ||
    ((platform.os === 'android' || searchAvailable()) && keyboardFrame().height > 0);
  const emptyAction = () => {
    if (unreadView() && !sessionSearchQuery().trim() && !projects.selected()) return;
    if (hasFilters()) return { title: tr('Clear'), run: clearFilters };
    if (showingArchivedSessions())
      return { title: tr('Show active chats'), run: () => setShowingArchivedSessions(false) };
    if (canCompose()) return { title: tr('New Chat'), run: openNewChat };
  };

  const initialLoading = () => {
    if (unreadView()) return false;
    const load = scopedSessionLoad();
    return !load.failed && !load.hasItems && (load.loading || listStatus() === 'connecting');
  };
  const refreshingEmptyList = () =>
    !unreadView() &&
    !scopedSessionLoad().hasItems &&
    scopedSessionLoad().refreshing &&
    !initialLoading();

  const pullRefreshing = signal(false);
  const pullKeepEmpty = signal(false);
  const serverEmpty = () => (scopedHosts().length === 0 ? directoryStatus() : undefined);
  const offlineChats = computed(() =>
    hasFilters()
      ? []
      : localHosts()
          .flatMap((h) => {
            const root = h.owner.rootId;
            if (selectedScopeRootId() && selectedScopeRootId() !== root) return [];
            const saved = savedHosts().find((host) => host.rootId === root);
            if (saved && saved.peerId !== h.owner.peer) return [];
            const known = new Set(hostSessions(root).map((item) => item.session.id));
            return h.chats
              .filter((chat) => !known.has(chat.sessionId))
              .map((chat) => ({ id: h.id, name: h.name, chat }));
          })
          .sort((a, b) => b.chat.savedAt - a.chat.savedAt),
  );
  const showEmpty = () =>
    !hasAnySessions() &&
    (!unreadView() || inbox.ready() || scopedHosts().length === 0) &&
    (unreadView() || !scopedSessionLoad().failed || scopedSessionLoad().hasItems) &&
    (unreadView() || canCompose() || scopedHosts().length === 0) &&
    (pullKeepEmpty() || (!initialLoading() && !refreshingEmptyList()));

  let pullToken = 0;
  const resetPull = () => {
    pullRefreshing.set(false);
    pullKeepEmpty.set(false);
  };
  effect(() => {
    selectedScopeRootId();
    pullToken++;
    resetPull();
  });
  const handleRefresh = () => {
    if (pullRefreshing()) return;
    const token = ++pullToken;
    pullKeepEmpty.set(showEmpty());
    pullRefreshing.set(true);
    if (unreadView()) {
      retryDisconnectedHosts(selectedScopeRootId());
      inbox.retry();
      resetPull();
      return;
    }
    void refreshAllSessions('retry', selectedScopeRootId()).finally(() => {
      if (token === pullToken) resetPull();
    });
  };

  const addComputer = () => {
    selection.dismiss();
    catalogSearch?.command('detach');
    openAddComputerFlow();
  };
  const onDelete = (item: ScopedSession) => {
    void deleteSession(item, async (title, computer, generation) => {
      catalogSearch?.command('detach');
      confirmingDelete.set(true);
      try {
        return await confirmDelete(
          tr('Delete conversation?'),
          tr('“{title}” on {computer} will be permanently deleted.', { title, computer }),
          [{ ...item, generation }],
        );
      } finally {
        confirmingDelete.set(false);
      }
    });
  };
  const openNewChat = () => {
    selection.dismiss();
    catalogSearch?.command('detach');
    props.onNewChat();
  };
  const openRename = (item: ScopedSession) => {
    catalogSearch?.command('detach');
    renameValue.set(item.session.title);
    renamingItem.set(item);
  };

  const renameDirty = () => renameValue() !== renamingItem()?.session.title;
  const canDismissRename = () => !renamingBusy() && !renameDirty();
  const closeRename = async () => {
    if (renamingBusy() || (renameDirty() && !(await confirmDiscard()))) return;
    renamingItem.set(null);
  };

  const renameDisabled = () => renamingBusy() || !renameValue().trim();
  const submitRename = async () => {
    const item = renamingItem();
    if (!item || renameDisabled()) return;
    renamingBusy.set(true);
    try {
      const ok = await renameSession(item, renameValue());
      if (ok) renamingItem.set(null);
    } finally {
      renamingBusy.set(false);
    }
  };

  function RenameSheet() {
    const ios = platform.os === 'ios';
    const form = () => (
      <Scroll
        testID="rename-form"
        style={{ flex: 1, minHeight: 0 }}
        contentStyle={{
          paddingTop: ios ? 16 : 0,
          paddingBottom: ios ? 'env(safe-area-inset-bottom)' : renameLayout.bottomPadding(),
        }}
        keyboardDismissMode="interactive"
        keyboardShouldPersistTaps="handled"
      >
        <InsetGroup elevated>
          <View style={{ paddingHorizontal: 16, paddingVertical: ios ? 0 : 10 }}>
            <Input
              accessibilityLabel={tr('Conversation title')}
              value={renameValue()}
              autoFocus={ios}
              returnKeyType={ios ? 'done' : undefined}
              onSubmit={ios ? () => void submitRename() : undefined}
              disabled={renamingBusy()}
              placeholder={tr('Conversation title')}
              onChange={({ value }) => renameValue.set(value)}
              style={{
                minHeight: 44,
                ...type.body,
                color: token('foreground'),
                placeholderColor: token('muted-foreground'),
                backgroundColor: 'transparent',
              }}
            />
          </View>
        </InsetGroup>

        <If when={!ios}>
          <View style={{ paddingHorizontal: spacing.pageX }}>
            <ActionButton
              title={tr('Save')}
              variant="glassPrimary"
              disabled={renameDisabled()}
              onPress={() => void submitRename()}
            />
          </View>
        </If>
      </Scroll>
    );
    if (ios) {
      const nav = createNavStack(['rename']);
      return (
        <Dialog
          open={renamingItem() !== null}
          presentation="pageSheet"
          detents={['medium', 'large']}
          animation={reduceMotion() ? 'none' : 'slide'}
          accessibilityLabel={tr('Rename conversation')}
          closeOnSwipe={canDismissRename()}
          closeOnEscape={canDismissRename()}
          closeOnBackdropPress={canDismissRename()}
          onCancel={() => {
            if (!canDismissRename()) void closeRename();
          }}
          onOpenChange={({ open }) => {
            if (!open && canDismissRename()) renamingItem.set(null);
          }}
          style={{ flex: 1 }}
        >
          <NavStack state={nav} style={{ flex: 1 }}>
            {() => (
              <NavPage
                title={tr('Rename conversation')}
                style={{ flex: 1, backgroundColor: token('grouped-bg') }}
                ios={{
                  headerLeftItems: [
                    {
                      key: 'cancel',
                      systemItem: 'cancel',
                      label: tr('Cancel'),
                      disabled: renamingBusy(),
                      onPress: () => void closeRename(),
                    },
                  ],
                  headerRightItems: [
                    {
                      key: 'save',
                      systemItem: 'save',
                      label: tr('Save'),
                      disabled: renameDisabled(),
                      onPress: () => void submitRename(),
                    },
                  ],
                }}
              >
                {form()}
              </NavPage>
            )}
          </NavStack>
        </Dialog>
      );
    }
    return (
      <Sheet
        open={renamingItem() !== null}
        accessibilityLabel={tr('Rename conversation')}
        detents={[windowSize().height <= 430 ? 'large' : 'medium']}
        closeOnSwipe={canDismissRename()}
        closeOnEscape={canDismissRename()}
        closeOnBackdropPress={canDismissRename()}
        onOpenChange={({ open }) => {
          if (!open && canDismissRename()) renamingItem.set(null);
        }}
        backdropStyle={{ backgroundColor: token('scrim') }}
        popupStyle={{
          ...renameLayout.extraGutters(),
          ...renameLayout.keyboardBounds(),
          backgroundColor: token('grouped-bg'),
          borderTopLeftRadius: 20,
          borderTopRightRadius: 20,
          borderCurve: 'continuous',
          paddingTop: 4,
        }}
      >
        <SheetHeader
          title={tr('Rename conversation')}
          action={tr('Cancel')}
          disabled={renamingBusy()}
          onPress={() => void closeRename()}
        />
        {form()}
      </Sheet>
    );
  }

  const headerLeftItems = computed(() =>
    selection.editingLayout()
      ? [
          {
            key: 'select-all',
            label: selection.allLabel(),
            disabled: selection.busy(),
            onPress: () => selection.toggle(),
          },
        ]
      : [
          {
            key: 'chat-projects',
            symbol: projects.selectionKey() ? 'folder.fill' : 'folder',
            label: tr('Projects'),
            title:
              savedHosts().length > 1 || windowSize().width < 320 * fontScale()
                ? undefined
                : tr('Projects'),
            menu: projectMenu(projects),
          },
          ...(savedHosts().length > 1
            ? [
                {
                  key: 'chat-computers',
                  symbol: scopedComputer()
                    ? 'line.3.horizontal.decrease.circle.fill'
                    : 'laptopcomputer',
                  label: scopedComputer()
                    ? tr('Computer: {name}', { name: scopedComputer()! })
                    : tr('Computer'),
                  menu: scopeItems().map(({ id, label, statusLabel }) => ({
                    label: statusLabel ? label + ' · ' + statusLabel : label,
                    checked: (selectedScopeRootId() ?? '') === id,
                    onSelect: () => {
                      selection.dismiss();
                      selectScope(id || null);
                    },
                  })),
                },
              ]
            : []),
        ],
  );
  const openJoinRoom = async () => {
    catalogSearch?.command('detach');
    joiningRoom.set(true);
    try {
      const { action, value } = await AlertDialog.show({
        title: tr('Join Room'),
        input: { placeholder: tr('Paste invitation link') },
        actions: [
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
          { id: 'preview', label: tr('Open link') },
        ],
      });
      if (action !== 'preview' || !props.active()) return;
      const uri = parseRoomInviteUri(value ?? '');
      if (!uri) return showToast(tr('Enter a valid Room invitation link.'));
      handleIncomingUrl(uri);
    } finally {
      joiningRoom.set(false);
    }
  };
  const moreItems = () => [
    {
      id: 'select',
      label: tr('Select Chats'),
      icon: 'checkmark.circle',
      disabled: !selection.canBegin(),
    },
    {
      id: 'archive',
      label: showingArchivedSessions() ? tr('Show active chats') : tr('Show archived chats'),
    },
    ...(platform.os === 'ios'
      ? offlineMirroredHosts().map(({ rootId, hostName }) => ({
          id: 'offline:' + rootId,
          label: tr('Offline chats') + ' · ' + hostName,
          icon: 'laptopcomputer',
          disabled: joinedServer()?.sync === 'accessDenied',
        }))
      : serverConfigured()
        ? [
            {
              id: 'mirror',
              label: tr('Search across computers'),
              icon: 'magnifyingglass',
              disabled: joinedServer()?.sync === 'accessDenied',
            },
          ]
        : []),
    { id: 'add-computer', label: tr('Add Computer…') },
    { id: 'join-room', label: tr('Join Room…'), icon: 'person.2.badge.plus' },
  ];
  const selectMore = (id: string) => {
    if (id === 'select') beginSelection();
    else if (id === 'archive') setShowingArchivedSessions(!showingArchivedSessions());
    else if (id === 'mirror') props.onOpenMirror();
    else if (id.startsWith('offline:')) {
      const host = offlineMirroredHosts().find((host) => 'offline:' + host.rootId === id);
      if (host && joinedServer()?.sync !== 'accessDenied') props.onOpenMirror(host.rootId);
    } else if (id === 'add-computer') addComputer();
    else if (id === 'join-room') void openJoinRoom();
  };
  effect(() => {
    if (!shortcutsEnabled()) return;
    return keymap.bind('mod+n', openNewChat, { when: 'notEditing', title: tr('New Chat') });
  });
  const headerRightItems = computed(() => {
    if (selection.editingLayout())
      return [
        {
          key: 'done',
          systemItem: 'done' as const,
          label: tr('Done'),
          disabled: selection.busy(),
          onPress: selection.done,
        },
      ];
    return [
      {
        key: 'compose',
        symbol: 'square.and.pencil',
        label: tr('New Chat'),
        onPress: () => {
          if (canCompose()) openNewChat();
          else addComputer();
        },
      },
      {
        key: 'filter-menu',
        transitionId: 'chats-overflow',
        symbol: 'ellipsis.circle',
        label: tr('More'),
        menu: moreItems().map(({ id, label, icon, disabled }) => ({
          label,
          symbol: icon,
          disabled,
          onSelect: () => selectMore(id),
        })),
      },
    ];
  });

  const headerActions = () => (
    <View style={{ flexDirection: 'row' }}>
      <If when={selection.editingLayout()}>
        <ActionButton
          variant="quiet"
          compact
          minHeight={44}
          title={selection.allLabel()}
          disabled={selection.busy()}
          onPress={() => selection.toggle()}
        />
        <ActionButton
          variant="quiet"
          compact
          minHeight={44}
          title={tr('Done')}
          disabled={selection.busy()}
          onPress={selection.done}
        />
      </If>
      <If when={platform.os !== 'android' && !selection.editingLayout() && selection.canBegin()}>
        <ActionButton
          variant="quiet"
          compact
          minHeight={44}
          title={tr('Select Chats')}
          onPress={beginSelection}
        />
      </If>
      <If when={!selection.editingLayout() && canCompose()}>
        <Button
          accessibilityLabel={tr('New Chat')}
          onPress={openNewChat}
          style={{
            minHeight: 44,
            minWidth: 44,
            alignItems: 'center',
            justifyContent: 'center',
          }}
        >
          <Icon name="compose" color={token('primary')} size={20} />
        </Button>
      </If>
      <If when={!selection.editing()}>
        <MenuButton
          accessibilityLabel={tr('More')}
          items={
            platform.os === 'android'
              ? moreItems()
              : moreItems().filter((item) => item.id !== 'select')
          }
          onSelect={({ id }) => selectMore(id)}
        >
          <View
            style={{
              minHeight: 44,
              minWidth: 44,
              alignItems: 'center',
              justifyContent: 'center',
            }}
          >
            <Icon name="more" color={token('primary')} size={20} />
          </View>
        </MenuButton>
      </If>
    </View>
  );
  const selecting = () => platform.os === 'android' && selection.editing();

  return (
    <NavPage
      style={{ flex: 1 }}
      title={title()}
      headerLargeTitle={!selection.editingLayout()}
      headerTransparent={platform.os !== 'android'}
      headerBackgroundOnScroll={platform.os !== 'android'}
      headerShadowVisible={false}
      ios={{
        headerLeftItems: headerLeftItems(),
        headerRightItems: headerRightItems(),
      }}
      headerRight={platform.os === 'android' ? headerActions() : undefined}
      popOnBack={!selecting()}
      onBackPress={
        platform.os === 'android'
          ? () => {
              if (selection.editing()) selection.done();
            }
          : undefined
      }
      header={
        platform.os !== 'android' ? (
          <ScreenHeader
            title={title()}
            large={!selection.editingLayout()}
            trailing={headerActions()}
          />
        ) : undefined
      }
    >
      <CatalogContent />
    </NavPage>
  );

  function CatalogContent() {
    // Only descendants of NavPage see UIKit's header, tab bar and accessory insets.
    const insets = safeAreaInsets();
    const stickyTabsHeight = signal(0);
    let marker: ViewRef;
    let viewportHeight = 0;
    const catalogEnd = signal(0);
    const barHeight = signal(spacing.rowMinHeight + 8);
    const selectionBarBottom = () => Math.max(insets().bottom, keyboardFrame().height) + 8;
    const bottomPadding = (): number =>
      selection.editingLayout()
        ? selectionBarBottom() + barHeight() + spacing.pageX
        : props.active() && searchAvailable()
          ? Math.max(props.bottomPadding, keyboardFrame().height)
          : props.bottomPadding;
    // Restore only after the new content extent has been applied. Otherwise the
    // native shrink clamp and scrollTo can both subtract the old offset.
    const restorePosition = () => {
      const top = -insets().top;
      // UIKit clamps scrollTo against the actual adjustedContentInset, including
      // the current tab bar and accessory. A JS content-height cap loses that range.
      const saved = positions.get(category()) ?? top;
      const y =
        platform.os === 'ios'
          ? saved
          : Math.max(top, Math.min(saved, catalogEnd() + bottomPadding() - viewportHeight));
      positions.set(category(), y);
      viewport?.ref.scrollTo({ y, animated: false });
      setCatalogBrowsing(y > 1);
    };

    const strokeInsets = computed(() =>
      catalogInsets(insets(), stickyTabsHeight(), bottomPadding()),
    );
    effect(() => {
      strokeInsets();
      catalogEnd();
      untracked(selection.layout);
    });
    cleanup(() => {
      viewport = undefined;
      selection.resetGestures();
    });

    function attach(ref: ScrollRef) {
      viewport = {
        ref,
        insets: strokeInsets,
        async measure() {
          const [box, end] = await Promise.all([ref.measure(), marker.measure()]);
          if (!box || !end) return;
          const top = box.pagePosition.y;
          return { top, bottom: top + box.bounds.size.height, offset: scrollOffset(top, end) };
        },
      };
    }

    return (
      <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
        <If when={searchAvailable()}>
          <CatalogSearchControl onRef={(ref) => (catalogSearch = ref)} />
        </If>
        <Scroll
          ref={attach}
          testID="chat-catalog"
          keyboardDismissMode="interactive"
          keyboardShouldPersistTaps="handled"
          scrollValue={catalogOffset}
          refreshing={pullRefreshing()}
          onRefresh={handleRefresh}
          style={{ flex: 1 }}
          onLayout={({ bounds }) => {
            viewportHeight = bounds.size.height;
            selection.layout();
          }}
          onScrollDragStart={(event) => {
            selection.cancelStroke();
            selection.dismiss();
            pager.start(event);
          }}
          onScroll={(event) => {
            positions.set(category(), event.offset.y);
            selection.scroll(event.offset.y);
            setCatalogBrowsing(event.offset.y > 1);
            pager.scroll(event);
          }}
          onScrollEnd={pager.end}
          contentStyle={{
            flexGrow: hasAnySessions() ? 0 : 1,
            paddingTop: 8,
            paddingLeft: platform.os === 'android' ? insets().left : undefined,
            paddingRight: platform.os === 'android' ? insets().right : undefined,
            paddingBottom: bottomPadding(),
          }}
        >
          <If when={!selection.editingLayout()}>
            <If when={platform.os !== 'ios'}>
              <SearchField
                value={sessionSearchQuery()}
                placeholder={tr('Search chats or projects')}
                onChange={setSessionSearchQuery}
              />
            </If>

            <ChatTabs
              scroll={catalogOffset}
              onHeight={stickyTabsHeight.set}
              selected={category()}
              counts={sections().counts}
              canPage={canPage()}
              onNextPage={nextPage}
              onSelect={(next) => {
                selection.dismiss();
                hapticSelection(category(), next);
                category.set(next);
              }}
            >
              <If when={scopedComputer()}>
                {(name) => (
                  <Button
                    accessibilityLabel={
                      tr('Clear') + ' · ' + tr('Computer: {name}', { name: name() })
                    }
                    onPress={() => {
                      selection.dismiss();
                      selectScope(null);
                    }}
                    style={{
                      alignSelf: 'flex-start',
                      minHeight: spacing.rowMinHeight,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 6,
                      marginHorizontal: spacing.pageX,
                      marginTop: 8,
                      paddingHorizontal: 12,
                      borderRadius: spacing.pillRadius,
                      backgroundColor: token('primary-tint'),
                    }}
                  >
                    <Icon name="laptop" color={token('primary')} size={16} />
                    <Text
                      style={{
                        ...type.bodyMedium,
                        color: token('primary'),
                        flexShrink: 1,
                        numberOfLines: 1,
                        textOverflow: 'ellipsis',
                      }}
                    >
                      {name()}
                    </Text>
                    <Icon name="close" color={token('primary')} size={14} />
                  </Button>
                )}
              </If>
            </ChatTabs>
            <ProjectFilter
              projects={projects}
              pagingScope={pagingScope}
              unread={unreadView}
              unreadReady={inbox.ready}
              unreadSync={inbox.sync}
              unreadRetry={inbox.retry}
            />

            <If when={platform.os !== 'ios' && savedHosts().length > 1}>
              <ScopePills
                items={scopeItems()}
                selectedId={selectedScopeRootId() ?? ''}
                onSelect={(id) => {
                  selection.dismiss();
                  selectScope(id || null);
                }}
              />
            </If>
          </If>
          <If
            when={
              !props.hasBakaTab &&
              !selection.editingLayout() &&
              !sessionSearchQuery().trim() &&
              !projects.selected() &&
              !showingArchivedSessions() &&
              scopedBakas().length > 0 &&
              category() === 'all'
            }
          >
            <If
              when={bakaStrip()}
              else={
                <View
                  style={{
                    marginHorizontal: spacing.pageX,
                    marginBottom: 12,
                    borderRadius: spacing.groupRadius,
                    borderCurve: 'continuous',
                    backgroundColor: token('surface'),
                    overflow: 'hidden',
                  }}
                >
                  <Each of={scopedBakas()} key={(baka) => baka.host.rootId}>
                    {(baka) => (
                      <BakaReadMenu baka={baka()}>
                        <GroupRow
                          title="Baka"
                          subtitle={baka().outbox?.preview || undefined}
                          chevron
                          leading={
                            baka().session?.session.activity === 'working' ||
                            baka().session?.session.activity === 'waiting' ? (
                              <ThinkingMark
                                size={18}
                                surface="surface"
                                state={() =>
                                  baka().session?.session.activity === 'waiting'
                                    ? 'waiting'
                                    : 'working'
                                }
                              />
                            ) : (
                              <Icon name="baka" color={token('primary')} size={16} />
                            )
                          }
                          trailing={
                            baka().session?.session.activity === 'working' ? (
                              <ShimmerText
                                text={tr('Running')}
                                style={type.caption}
                                surface="surface"
                              />
                            ) : baka().unread ? (
                              <StatusDot kind="unread" size={7} />
                            ) : undefined
                          }
                          onPress={() => void openBaka(baka().host.rootId, baka().host.hostName)}
                        />
                      </BakaReadMenu>
                    )}
                  </Each>
                </View>
              }
            >
              <Scroll
                horizontal
                scrollbar={false}
                style={{ flexGrow: 0, flexShrink: 0, marginBottom: 12 }}
                contentStyle={{ paddingHorizontal: spacing.pageX }}
              >
                <View style={{ flexDirection: 'row', gap: 8 }}>
                  <Each of={scopedBakas()} key={(baka) => baka.host.rootId}>
                    {(baka) => (
                      <BakaReadMenu baka={baka()}>
                        <View
                          role="button"
                          accessibilityLabel={tr('{name} Baka', { name: baka().host.hostName })}
                          onPress={() => void openBaka(baka().host.rootId, baka().host.hostName)}
                          class="active:bg-row-pressed"
                          style={{
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 7,
                            minHeight: 38,
                            maxWidth: 172,
                            paddingHorizontal: 12,
                            backgroundColor: token('surface'),
                            borderRadius: 12,
                            borderCurve: 'continuous',
                          }}
                        >
                          <If
                            when={
                              baka().session?.session.activity === 'working' ||
                              baka().session?.session.activity === 'waiting'
                            }
                            else={
                              baka().unread ? (
                                <StatusDot kind="unread" size={7} />
                              ) : (
                                <Icon name="baka" color={token('muted-foreground')} size={14} />
                              )
                            }
                          >
                            <ThinkingMark
                              size={14}
                              surface="surface"
                              state={() =>
                                baka().session?.session.activity === 'waiting'
                                  ? 'waiting'
                                  : 'working'
                              }
                            />
                          </If>
                          <Text
                            style={{
                              ...type.footnote,
                              color: token('foreground'),
                              numberOfLines: 1,
                              textOverflow: 'ellipsis',
                              flexShrink: 1,
                            }}
                          >
                            {tr('{name} Baka', { name: baka().host.hostName })}
                          </Text>
                        </View>
                      </BakaReadMenu>
                    )}
                  </Each>
                </View>
              </Scroll>
            </If>
          </If>

          <If
            when={
              platform.os !== 'ios' &&
              !selection.editingLayout() &&
              serverConfigured() &&
              (sessionSearchQuery().trim() ||
                offlineMirroredHosts().length > 0 ||
                !hasAnySessions())
            }
          >
            <View
              style={{
                marginHorizontal: spacing.pageX,
                marginBottom: 12,
                borderRadius: spacing.groupRadius,
                borderCurve: 'continuous',
                backgroundColor: token('surface'),
                overflow: 'hidden',
              }}
            >
              <GroupRow
                leading={<Icon name="search" color={token('primary')} size={17} />}
                title={tr('Search across computers')}
                disabled={joinedServer()?.sync === 'accessDenied'}
                chevron
                divider={offlineMirroredHosts().length > 0}
                onPress={() => props.onOpenMirror()}
              />
              <Each of={offlineMirroredHosts()} key={(host) => host.rootId}>
                {(host, index) => (
                  <GroupRow
                    leading={<Icon name="laptop" color={token('muted-foreground')} size={17} />}
                    title={host().hostName}
                    subtitle={tr('Offline · Read-only')}
                    chevron
                    divider={index() < offlineMirroredHosts().length - 1}
                    onPress={() => props.onOpenMirror(host().rootId)}
                  />
                )}
              </Each>
            </View>
          </If>

          <HostListNotices
            hosts={scopedHosts()}
            sync={(rootId) => {
              if (unreadView()) return inbox.sync(rootId);
              const sync = hostSessionSync(rootId);
              const errors = noticeErrors(rootId);
              return mergeHostSyncError(sync, errors.joinedRooms, errors.search);
            }}
            showOffline={
              unreadView() &&
              (hasAnySessions() ||
                canCompose() ||
                listStatus() === 'connecting' ||
                scopedHosts().some(({ rootId }) => hostConnectionProgress(rootId)))
            }
            syncErrorTitle={tr('Could not sync chats')}
            syncErrorDetail={(rootId) =>
              !unreadView() && visibleRoots().has(rootId)
                ? tr('Previously loaded chats remain visible.')
                : undefined
            }
            onRetry={(rootId) => {
              if (unreadView()) return inbox.retry(rootId);
              retryHostNotice(rootId, noticeErrors(rootId), {
                sessions: retryHostSessions,
                joinedRooms: refreshJoinedRooms,
                search: () => matches.refetch(),
              });
            }}
            showSyncProgress={
              !pullRefreshing() &&
              (unreadView() || scopedSessionLoad().hasItems || scopedHosts().length > 1)
            }
          />

          <SessionSection
            highlighted={highlighted}
            selection={selection}
            pointerRow={pointerRow}
            title={tr('Needs Attention')}
            headerTrailing={firstSection() === 'attention' ? <MarkAllReadButton /> : undefined}
            items={sections().attention}
            onOpen={openRow}
            onDelete={onDelete}
            onRequestRename={openRename}
          />
          <SessionSection
            highlighted={highlighted}
            selection={selection}
            pointerRow={pointerRow}
            title={tr('Running')}
            headerTrailing={firstSection() === 'working' ? <MarkAllReadButton /> : undefined}
            items={sections().working}
            onOpen={openRow}
            onDelete={onDelete}
            onRequestRename={openRename}
          />
          <SessionSection
            highlighted={highlighted}
            selection={selection}
            pointerRow={pointerRow}
            title={tr('Pinned')}
            headerTrailing={firstSection() === 'pinned' ? <MarkAllReadButton /> : undefined}
            items={sections().pinned}
            onOpen={openRow}
            onDelete={onDelete}
            onRequestRename={openRename}
          />
          <If when={joinedRows().length}>
            <InsetGroup header={tr('Joined Rooms')}>
              <Each
                of={joinedRows()}
                key={(room) =>
                  JSON.stringify([
                    room.rootId,
                    room.membershipId,
                    room.generation,
                    room.computer.scope,
                  ])
                }
              >
                {(room, i) => (
                  <GroupRow
                    title={room().title}
                    trailing={
                      room().activity === 'waiting' ? <StatusDot kind="waiting" /> : undefined
                    }
                    subtitle={[
                      room().activity === 'waiting' && tr('Waiting for your response'),
                      room().hostName,
                      scopedHosts().length > 1 && room().guestHostName,
                    ]
                      .filter(Boolean)
                      .join(' · ')}
                    chevron
                    divider={i() + 1 < joinedRows().length}
                    disabled={selection.editing()}
                    onPress={() =>
                      props.onOpenJoinedRoom(room(), room().computer, room().generation)
                    }
                  />
                )}
              </Each>
            </InsetGroup>
          </If>
          <Each of={sections().projects} key={(section) => section.group.key}>
            {(section) => (
              <SessionSection
                highlighted={highlighted}
                selection={selection}
                pointerRow={pointerRow}
                title={projects.title(section().group)}
                headerTrailing={
                  firstSection() === 'project:' + section().group.key ? (
                    <MarkAllReadButton />
                  ) : undefined
                }
                items={section().items}
                project={disclosure(section().group)}
                onOpen={openRow}
                onDelete={onDelete}
                onRequestRename={openRename}
              />
            )}
          </Each>
          <SessionSection
            highlighted={highlighted}
            selection={selection}
            pointerRow={pointerRow}
            title={
              projects.grouped()
                ? tr('Rooms')
                : showingArchivedSessions()
                  ? tr('Archived')
                  : tr('Recent')
            }
            headerTrailing={firstSection() === 'recent' ? <MarkAllReadButton /> : undefined}
            items={sections().recent}
            onOpen={openRow}
            onDelete={onDelete}
            onRequestRename={openRename}
          />

          <If when={offlineFailure() === 'index'}>
            <ActionButton variant="quiet" title={tr('Retry')} onPress={() => void retryIndex()} />
          </If>
          <If when={offlineChats().length}>
            <InsetGroup>
              <Each of={offlineChats()} key={(entry) => entry.id + ':' + entry.chat.sessionId}>
                {(entry, index) => (
                  <GroupRow
                    title={
                      entry().chat.baka
                        ? 'Baka · ' + entry().name
                        : entry().chat.title || entry().name
                    }
                    subtitle={
                      entry().chat.draft
                        ? tr('[Draft] {text}', { text: entry().chat.draft })
                        : entry().chat.preview
                    }
                    divider={index() + 1 < offlineChats().length}
                    onPress={() =>
                      props.onOpenLocal({ id: entry().id, sessionId: entry().chat.sessionId })
                    }
                  />
                )}
              </Each>
            </InsetGroup>
          </If>
          <If when={!offlineChats().length && initialLoading() && !pullRefreshing()}>
            <ListSkeleton />
          </If>
          <If when={!offlineChats().length && refreshingEmptyList() && !pullRefreshing()}>
            <Text
              style={{
                ...type.footnote,
                color: token('muted-foreground'),
                paddingHorizontal: spacing.pageX,
              }}
            >
              {tr('Loading…')}
            </Text>
          </If>
          <If when={!offlineChats().length && showEmpty() ? serverEmpty() : undefined}>
            {(status) => (
              <View style={{ flex: 1, justifyContent: 'center', paddingBottom: 40 }}>
                <EmptyState
                  icon="laptop"
                  tint="muted"
                  title={status()}
                  subtitle={
                    joinedServer()?.sync === 'accessDenied'
                      ? tr('Check your access with the server administrator.')
                      : undefined
                  }
                />
              </View>
            )}
          </If>
          <If when={!offlineChats().length && showEmpty() && !serverEmpty()}>
            <View
              style={compactEmpty() ? {} : { flex: 1, justifyContent: 'center', paddingBottom: 40 }}
            >
              <EmptyState
                compact={compactEmpty()}
                icon="chat"
                title={
                  unreadView() &&
                  !sessionSearchQuery().trim() &&
                  !projects.selected() &&
                  inbox.ready()
                    ? tr('No unread chats')
                    : hasFilters()
                      ? unreadView() || scopedCatalogComplete()
                        ? tr('No matching chats')
                        : tr('No matches yet')
                      : tr('No conversations yet')
                }
                actionTitle={emptyAction()?.title}
                onAction={emptyAction()?.run}
              />
              <If when={hasFilters() && canPage() && !loadingMoreSessions()}>
                <ActionButton variant="quiet" title={tr('Load more')} onPress={nextPage} />
              </If>
            </View>
          </If>
          <If
            when={
              !offlineChats().length &&
              !hasAnySessions() &&
              !initialLoading() &&
              !refreshingEmptyList() &&
              !scopedSessionLoad().failed &&
              listStatus() === 'offline' &&
              (!unreadView() ||
                !scopedHosts().some(({ rootId }) => hostConnectionProgress(rootId))) &&
              (platform.os === 'ios' || offlineMirroredHosts().length === 0)
            }
          >
            <View style={{ flex: 1, justifyContent: 'center', paddingBottom: 40 }}>
              <EmptyState
                icon="laptop"
                tint="muted"
                title={
                  scopedHosts().length === 1
                    ? tr('{name} is offline', { name: scopedHosts()[0].hostName })
                    : tr('Computer is offline')
                }
                actionTitle={
                  scopedHosts().length === 1
                    ? hostConnectionProgress(scopedHosts()[0].rootId)
                      ? tr('Reconnecting…')
                      : tr('Retry')
                    : undefined
                }
                actionDisabled={
                  scopedHosts().length === 1 && !!hostConnectionProgress(scopedHosts()[0].rootId)
                }
                onAction={() => void connectSavedHost(scopedHosts()[0].rootId)}
              />
              <If when={scopedHosts().length > 1}>
                <InsetGroup>
                  <Each of={scopedHosts()} key={(host) => host.rootId}>
                    {(host, index) => (
                      <GroupRow
                        title={host().hostName}
                        value={
                          hostConnectionProgress(host().rootId)
                            ? tr('Reconnecting…')
                            : tr('Connect')
                        }
                        disabled={!!hostConnectionProgress(host().rootId)}
                        divider={index() + 1 < scopedHosts().length}
                        onPress={() => void connectSavedHost(host().rootId)}
                      />
                    )}
                  </Each>
                </InsetGroup>
              </If>
            </View>
          </If>
          <Each of={[positionScope()]} key={(scope) => scope}>
            {() => {
              let first = true;
              return (
                <View
                  ref={(ref) => (marker = ref)}
                  onLayout={({ bounds }) => {
                    catalogEnd.set(bounds.origin.y);
                    if (first) restorePosition();
                    first = false;
                  }}
                />
              );
            }}
          </Each>
          <If
            when={
              !unreadView() &&
              loadingMoreSessions() &&
              !initialLoading() &&
              !refreshingEmptyList() &&
              !pullRefreshing()
            }
          >
            <Text
              style={{ ...type.footnote, color: token('muted-foreground'), textAlign: 'center' }}
            >
              {tr('Loading…')}
            </Text>
          </If>
        </Scroll>

        <If when={selection.editingLayout()}>
          <ChatListSelectionBar
            selection={selection}
            archived={showingArchivedSessions()}
            bottom={selectionBarBottom()}
            onHeight={barHeight.set}
          />
        </If>
        <If when={removal()}>
          {(request) => {
            const keep = signal(false);
            return (
              <ChatSheet
                ownHeader
                title={request().title}
                scrollId="room-removal"
                onClose={() => settleRemoval()}
              >
                <SheetHeader
                  title={request().title}
                  action={tr('Cancel')}
                  onPress={() => settleRemoval()}
                />
                <View style={{ paddingHorizontal: spacing.pageX, paddingVertical: 16, gap: 8 }}>
                  <Text style={{ ...type.body, color: token('foreground') }}>
                    {request().description}
                  </Text>
                  <If when={!keep()}>
                    <Text style={{ ...type.body, color: token('destructive') }}>
                      {tr('Room agents that will also be deleted ({count})', {
                        count: formatCount(request().count),
                      })}
                    </Text>
                  </If>
                </View>
                <InsetGroup elevated>
                  <SettingSwitch
                    title={tr('Keep room agents in Conversations')}
                    checked={keep()}
                    change={keep.set}
                  />
                </InsetGroup>
                <ActionButton
                  title={tr('Delete')}
                  variant="destructiveFilled"
                  onPress={() => settleRemoval(keep())}
                />
              </ChatSheet>
            );
          }}
        </If>
        <RenameSheet />
      </View>
    );
  }
}
