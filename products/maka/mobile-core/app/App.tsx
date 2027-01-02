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

import { startLiveActivityStore } from './state/liveActivity';
import { closeCodeBlock, codeBlockOpen, CodeBlockModal } from './CodeBlockModal';
import {
  registerNotificationActions,
  hasAgentEndpoint,
  hostQuery,
  type AgentObservation,
  type AgentSession,
} from './bridge';
import {
  batch,
  cleanup,
  computed,
  createMotion,
  effect,
  fontScale,
  keyboardFrame,
  lifecycle,
  nativeComponent,
  Overlay,
  platform,
  reduceMotion,
  safeAreaInsets,
  signal,
  Text,
  View,
  token,
  untracked,
} from 'nsh';
import {
  AlertDialog,
  createNavStack,
  Dialog,
  NavPage,
  NavStack,
  Toast,
  ToastStack,
} from 'nsh/base';
import { bakaTabSvg, bakaSelectedSvg } from './ui/Icon';
import {
  isAvailable,
  Icon as TabIcon,
  TabView,
  type TabBarItem,
  type TabAccessoryPlacement,
} from 'nsh/mobile';
import { tr } from './locale';
import { pendingBadge, pendingStatus } from './screens/inbox/pendingLabel';
import { adjacentChat, type Selection } from './screens/chats/chatListSelection';
import { NewChatSheet } from './screens/chats/NewChatSheet';
import { canCompose, type ChatListRows, ChatListScreen } from './screens/chats/ChatListScreen';
import { RunningChatsAccessory, RunningChatsSheet } from './screens/chats/RunningChats';
import { RoomInviteScreen } from './screens/chats/RoomInviteScreen';
import { JoinedRoomScreen } from './screens/chats/JoinedRoomScreen';
import { BakaHome, bakaRoot, createBakaFeedback } from './screens/chats/BakaHome';
import { ChatScreen } from './screens/chats/ChatScreen';
import {
  ServerEnrollmentScreen,
  ServerMirror,
  ServerSettingsScreen,
} from './screens/ServerScreens';
import type { ServerInvite, SessionRef } from '../../../../plugins/shared/makaServer';
import { DiffScreen } from './screens/chats/DiffScreen';
import { ProjectFilesScreen } from './screens/chats/ProjectFilesScreen';
import { InboxScreen } from './screens/inbox/InboxScreen';
import { ReviewDetailScreen } from './screens/inbox/ReviewDetailScreen';
import { NotesScreen } from './screens/NotesScreen';
import { AutomationsScreen, type AutomationScope } from './screens/AutomationsScreen';
import type { NotesTarget } from './state/notes';
import { AdvancedConnectSheet } from './screens/onboarding/AdvancedConnectSheet';
import { ConfirmDeviceScreen } from './screens/onboarding/ConfirmDeviceScreen';
import { ScanScreen } from './screens/onboarding/ScanScreen';
import { WelcomeScreen } from './screens/onboarding/WelcomeScreen';
import { ChannelsSettingsScreen } from './screens/settings/ChannelsSettingsScreen';
import { ComputerSettingsScreen } from './screens/settings/ComputerSettingsScreen';
import {
  MemoryEditor,
  MemorySettingsScreen,
  type MemoryTarget,
} from './screens/settings/MemorySettingsScreen';
import type { HostSettingDomain } from './screens/settings/hostSettingDomains';
import {
  RolesSettingsScreen,
  RoleEditor,
  type RoleTarget,
} from './screens/settings/RolesSettingsScreen';
import {
  PluginsSettingsScreen,
  PluginDetailScreen,
} from './screens/settings/PluginsSettingsScreen';
import {
  McpSettingsScreen,
  McpServerEditor,
  type McpTarget,
} from './screens/settings/McpSettingsScreen';
import {
  SkillsSettingsScreen,
  SkillDetailScreen,
  type SkillTarget,
} from './screens/settings/SkillsSettingsScreen';
import { GeneralSettingsScreen } from './screens/settings/GeneralSettingsScreen';
import {
  PromptTemplateEditor,
  PromptTemplatesSettingsScreen,
  type PromptTemplateTarget,
  type PromptTemplatesTarget,
} from './screens/settings/PromptTemplatesSettingsScreen';
import { ModelsSettingsScreen, ProviderPicker } from './screens/settings/ModelsSettingsScreen';
import {
  ConnectionFormScreen,
  type ConnectionTarget,
} from './screens/settings/ConnectionFormScreen';
import { ConnectionModelScreen } from './screens/settings/ConnectionModelScreen';
import { WebSearchSettingsScreen } from './screens/settings/WebSearchSettingsScreen';
import { NetworkLogScreen } from './screens/ConnectionDiagnostics';
import { NetworkSettingsScreen } from './screens/settings/NetworkSettingsScreen';
import { NotificationsSettingsScreen } from './screens/settings/NotificationsSettingsScreen';
import { SettingsRootScreen } from './screens/settings/SettingsRootScreen';
import type { ConnectionCatalog } from './state/settings/models';
import { pruneOfflineDrafts, seedSideDraft, sendDraft, type ParsedDiffFile } from './state/chat';
import type { SideDraftRequest } from './state/sideQuestions';
import {
  activeHostInfo,
  hostListStatus,
  scopedHosts,
  closeAddComputerFlow,
  currentDeepLink,
  showToast,
  clearDeepLink,
  clearPendingDeepLink,
  currentPendingTicket,
  currentToastMessage,
  toastUndo,
  dismissToast,
  hasPairedHosts,
  hasOfflineMirror,
  joinedServer,
  hostBootstrapError,
  isBootstrapped,
  isPairingBusy,
  openAddComputerFlow,
  isPairingModalOpen,
  startHostPool,
  rememberConversation,
  resumeConversation,
  initialComputer,
  restoredLocal,
  hostById,
  hostConnectionState,
  savedHosts,
} from './state/hostPool';
import { watchOffline, localHosts, localItem, offlineHost } from './state/offline';
import { conversationBookmark } from './state/lastConversation';
import type { RoomComputer } from './state/roomInvite';
import { notificationBinding } from './state/notificationPolicy';
import {
  allowsSessionHost,
  consumeUnpairedRootLink,
  followNewChatLink,
  type SessionLink,
} from './state/pendingDeepLink';
import { requestedReview, startNotifications, viewingSession } from './state/notifications';
import { startInboxStore, pendingSummary, type InboxItem } from './state/inbox';
import { hapticSelection } from './state/preferences';
import {
  activeHostBakaSessionId,
  watchBakaAppearance,
  catalogHeadDeferred,
  findScopedSession,
  runningChats,
  joinedRoomForMember,
  startSessionsStore,
  type JoinedRoom,
  type ScopedSession,
} from './state/sessions';
import { motion, spacing, type } from './theme/tokens';
import { replaceMemberRoutes } from './state/bakaWorkItems';
import { ActionButton, BannerNotice, Button, ScreenHeader } from './ui';

type OnboardingRoute =
  | { name: 'networkLog'; volume?: string }
  | { name: 'welcome' }
  | { name: 'scan'; purpose: 'pair' | 'server' }
  | { name: 'confirm' }
  | { name: 'server'; invitation?: ServerInvite };
type MirrorDetail = { name: 'mirrorDetail'; ref: SessionRef };
type ChatsRoute =
  | { name: 'automations'; scope: AutomationScope }
  | { name: 'baka'; rootId?: string }
  | InboxRoute
  | { name: 'list' }
  | { name: 'server'; invitation: ServerInvite }
  | { name: 'roomInvite'; uri: string }
  | { name: 'joinedRoom'; room: JoinedRoom; computer: RoomComputer }
  | { name: 'mirror'; rootId?: string }
  | MirrorDetail
  | ({ name: 'notes'; backLabel?: string } & NotesTarget)
  | {
      name: 'chat';
      item: ScopedSession;
      main?: ScopedSession;
      syntheticMain?: boolean;
      zoomSource?: string;
    }
  | { name: 'sideDraft'; request: SideDraftRequest }
  | { name: 'files'; item: ScopedSession; fileDragScope: () => string | undefined }
  | { name: 'diff'; item: ScopedSession; file: ParsedDiffFile; zoomSource?: string };
type InboxRoute = { name: 'pending' } | { name: 'review'; item: InboxItem; binding?: string };
type SettingsRoute =
  | { name: 'automations'; scope: AutomationScope }
  | { name: 'networkLog'; volume?: string }
  | { name: 'notifications' }
  | { name: 'serverSettings' }
  | { name: 'server'; invitation?: ServerInvite }
  | { name: 'scan'; purpose: 'server' }
  | { name: 'memory'; rootId: string; target: MemoryTarget }
  | { name: 'promptTemplates'; rootId: string; target: PromptTemplatesTarget }
  | { name: 'promptTemplate'; rootId: string; target: PromptTemplateTarget }
  | { name: 'role'; rootId: string; target: RoleTarget }
  | { name: 'plugin'; rootId: string; instance: string[] }
  | { name: 'mcpServer'; rootId: string; target: McpTarget }
  | { name: 'skill'; rootId: string; target: SkillTarget }
  | { name: 'root' }
  | ({ name: 'notes' } & NotesTarget)
  | { name: 'computer'; rootId: string }
  | { name: 'hostSetting'; domain: HostSettingDomain; rootId: string; backLabel?: string }
  | { name: 'providers'; rootId: string; catalog: () => ConnectionCatalog | null }
  | { name: 'connection'; rootId: string; target: ConnectionTarget; backLabel?: string }
  | {
      name: 'model';
      rootId: string;
      connectionId: string;
      modelId: string;
      connectionName: string;
    };

function OnboardingFlow(props: { isModal: boolean; sheetReady?: () => boolean }) {
  const nav = createNavStack<OnboardingRoute>([{ name: 'welcome' }]);

  const pushConfirm = () => {
    const routes = nav.routes();
    if (routes[routes.length - 1]?.name !== 'confirm') {
      nav.push({ name: 'confirm' });
    }
  };

  effect(() => {
    if (!currentPendingTicket()) {
      const routes = nav.routes();
      if (routes[routes.length - 1]?.name === 'confirm') {
        nav.popToRoot();
      }
    }
  });

  effect(() => {
    const link = currentDeepLink();
    if (!props.isModal && consumeUnpairedRootLink(link, clearDeepLink)) {
      showToast(tr('Open Settings → Remote Access on your computer and scan the QR code.'));
    } else if (link?.target === 'roomInvite' && !props.isModal) {
      clearDeepLink();
      showToast(tr('Connect a computer to join a Room.'));
    } else if (link?.target === 'session' && !props.isModal) {
      clearDeepLink();
      showToast(tr('Could not open the conversation.'));
    } else if (link?.target === 'server' && !props.isModal) {
      clearDeepLink();
      const confirmation = { name: 'server', invitation: link.invitation } as const;
      const routes = nav.routes();
      const current = routes.at(-1)?.name;
      if (current === 'scan' && routes.at(-2)?.name === 'server') {
        nav.setRoutes([...routes.slice(0, -2), confirmation]);
      } else if (current === 'scan' || current === 'server') {
        nav.replace(confirmation);
      } else {
        nav.push(confirmation);
      }
    } else if (link?.target === 'scan') {
      clearDeepLink();
      const current = nav.routes().at(-1);
      if (current?.name !== 'scan') nav.push({ name: 'scan', purpose: 'pair' });
      else if (current.purpose === 'server') nav.replace({ name: 'scan', purpose: 'pair' });
    }
  });

  return (
    <View style={{ flex: 1, backgroundColor: token('canvas') }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => {
          if (route.name === 'networkLog')
            return (
              <NetworkLogScreen
                volume={route.volume}
                onOpen={(volume) => nav.push({ name: 'networkLog', volume })}
                onBack={() => nav.pop()}
              />
            );
          if (route.name === 'server') {
            return (
              <ServerEnrollmentScreen
                invitation={route.invitation}
                scan={() => nav.push({ name: 'scan', purpose: 'server' })}
                backLabel={tr('Back')}
                onBack={() => nav.pop()}
                close={() => {
                  nav.popToRoot();
                  if (props.isModal) closeAddComputerFlow();
                }}
              />
            );
          }
          if (route.name === 'scan') {
            if (route.purpose === 'server') {
              return (
                <ScanScreen
                  onOpenLog={() => nav.push({ name: 'networkLog' })}
                  mode="server"
                  onBack={() => nav.pop()}
                  onPasteInvitation={() => nav.pop()}
                  onServerInvite={(invitation) =>
                    nav.setRoutes([...nav.routes().slice(0, -2), { name: 'server', invitation }])
                  }
                />
              );
            }
            return (
              <ScanScreen
                onOpenLog={() => nav.push({ name: 'networkLog' })}
                mode="pair"
                onBack={() => nav.pop()}
                onTicketReady={pushConfirm}
                onServerInvite={(invitation) => nav.replace({ name: 'server', invitation })}
              />
            );
          }
          if (route.name === 'confirm') {
            return (
              <ConfirmDeviceScreen
                onCancelled={() => nav.popToRoot()}
                onConfirmed={() => nav.popToRoot()}
              />
            );
          }
          return (
            <WelcomeScreen
              onOpenLog={() => nav.push({ name: 'networkLog' })}
              onStartScan={() => nav.push({ name: 'scan', purpose: 'pair' })}
              onCloseModal={props.isModal ? closeAddComputerFlow : undefined}
            />
          );
        }}
      </NavStack>
      <AdvancedConnectSheet
        onTicketReady={pushConfirm}
        onServerInvite={(invitation) => nav.push({ name: 'server', invitation })}
        onManualServer={() => nav.push({ name: 'server' })}
        ready={props.sheetReady}
      />
    </View>
  );
}

function MainTabShell() {
  const nativeTabs = isAvailable && platform.os === 'ios';
  const chatsTab = nativeTabs ? 1 : 0;
  const homeTab = nativeTabs ? 0 : 1;
  const restored = restoredLocal();
  const initial = restored && localItem(restored);
  const activeTab = signal(initial ? chatsTab : 0);
  const runningOpen = signal(false);
  const newChatOpen = signal(false);
  const choosingLinkHost = signal(0);
  const chatSelection = signal<Selection | null>(null);
  const selectingChats = () => activeTab() === chatsTab && chatSelection() !== null;
  let tabEpoch = 0;
  const selectTab = (index: number) => {
    if (index === untracked(activeTab)) return;
    tabEpoch++;
    activeTab.set(index);
  };
  const chatsNav = createNavStack<ChatsRoute>(
    initial ? [{ name: 'list' }, { name: 'chat', item: initial }] : [{ name: 'list' }],
  );
  function homeRoute(rootId?: string): ChatsRoute {
    const saved = hostById(rootId ?? bakaRoot() ?? '');
    const host = saved
      ? offlineHost(saved)
      : localHosts().find((h) => !rootId || h.owner.rootId === rootId);
    const chat = host?.chats.filter((c) => c.baka).sort((a, b) => b.savedAt - a.savedAt)[0];
    const item = host && chat && localItem({ id: host.id, sessionId: chat.sessionId });
    return item ? { name: 'chat', item } : { name: 'baka', rootId };
  }
  const homeNav = createNavStack<ChatsRoute>([
    nativeTabs ? homeRoute(initialComputer()) : { name: 'pending' },
  ]);
  const homeRoot = computed(() => {
    const page = homeNav.routes()[0];
    if (page?.name === 'baka') return bakaRoot(page.rootId);
    if (page?.name === 'chat') return page.item.rootId;
  });
  if (nativeTabs) watchBakaAppearance(homeRoot);
  const feedback = createBakaFeedback(homeRoot);
  const showPending = (review?: Extract<InboxRoute, { name: 'review' }>) => {
    const routes = homeNav.routes().slice();
    if (routes.at(-1)?.name === 'review') routes.pop();
    if (routes.at(-1)?.name !== 'pending') routes.push({ name: 'pending' });
    if (review) routes.push(review);
    homeNav.setRoutes(routes);
    selectTab(homeTab);
  };
  const switchComputer = (rootId: string) => {
    if (!hostById(rootId)) return;
    hapticSelection();
    homeNav.setRoutes([homeRoute(rootId)]);
    selectTab(homeTab);
  };
  effect(() => {
    if (!nativeTabs) return;
    const routes = homeNav.routes();
    const root = routes[0];
    if (root?.name !== 'chat') return;
    const { rootId, session } = root.item;
    const host = hostById(rootId);
    const active = activeHostBakaSessionId(rootId);
    const cached =
      root.item.localId &&
      localHosts().some(
        (h) => h.id === root.item.localId && (!host || h.owner.peer === host.peerId),
      );
    if ((cached || (!root.item.localId && host)) && (!active || active === session.id)) return;
    // NavStack keeps the pages (and unsent drafts) of the same route objects.
    homeNav.setRoutes([{ name: 'baka', rootId: host?.rootId }, ...routes.slice(1)]);
  });
  effect(() => {
    const review = requestedReview();
    if (!review) return;
    requestedReview.set(undefined);
    untracked(() => {
      clearPendingDeepLink();
      closeCodeBlock();
      if (isPairingModalOpen()) closeAddComputerFlow();
      showPending({ name: 'review', ...review });
    });
  });
  effect(() => {
    const top = homeNav.routes().at(-1);
    if (
      top?.name === 'review' &&
      top.binding &&
      notificationBinding(hostById(top.item.rootId)) !== top.binding
    )
      homeNav.remove(top);
  });
  effect(() => {
    const route =
      activeTab() === chatsTab
        ? chatsNav.routes().at(-1)
        : activeTab() === homeTab
          ? homeNav.routes().at(-1)
          : undefined;
    if (lifecycle() !== 'active' || isPairingModalOpen()) return viewingSession();
    if (route?.name === 'chat') {
      const { rootId, session } = route.item;
      if (nativeTabs && !session.incognito) {
        const home = homeNav.routes()[0] === route;
        const bookmark = conversationBookmark(hostById(rootId), home ? undefined : session.id);
        if (bookmark || !route.item.localId) rememberConversation(bookmark);
      }
      viewingSession({ rootId, sessionId: session.id });
    } else if (route?.name === 'review')
      viewingSession({ rootId: route.item.rootId, sessionId: route.item.sessionId });
    else viewingSession();
  });
  cleanup(() => viewingSession());
  effect(() => {
    const owners = localHosts();
    for (const nav of [chatsNav, homeNav]) {
      const routes = nav.routes();
      const valid = routes.filter(
        (route) =>
          route.name !== 'chat' ||
          !route.item.localId ||
          (nav === homeNav && route === routes[0]) ||
          owners.some(
            (h) =>
              h.id === route.item.localId &&
              (!hostById(route.item.rootId) ||
                hostById(route.item.rootId)?.peerId === h.owner.peer),
          ),
      );
      if (valid.length !== routes.length) nav.setRoutes(valid);
    }
  });
  const modelSettingsRevision = signal(0);
  const modelSettingsChanged = () => modelSettingsRevision.update((value) => value + 1);
  const settingsNav = createNavStack<SettingsRoute>([{ name: 'root' }]);
  const openNotes = (rootId: string) => settingsNav.push({ name: 'notes', rootId });

  let mirrorGeneration = joinedServer()?.generation;
  effect(() => {
    const server = joinedServer();
    const generation = server?.sync === 'accessDenied' ? undefined : server?.generation;
    if (mirrorGeneration === generation) return;
    mirrorGeneration = generation;
    for (const nav of [chatsNav, homeNav]) {
      const routes = untracked(() => nav.routes());
      const remaining = routes.filter(
        (route) => route.name !== 'mirror' && route.name !== 'mirrorDetail',
      );
      if (remaining.length !== routes.length) nav.setRoutes(remaining);
    }
  });

  const insets = safeAreaInsets();

  const tabHeight = () =>
    Math.max(spacing.tabBarHeight, type.footnote.lineHeight * fontScale() + 16);
  const rootBottomPadding = () =>
    nativeTabs
      ? 16
      : insets().bottom +
        (selectingChats() || keyboardFrame().height ? 0 : tabHeight()) +
        spacing.pageX;

  const tabItems = (): (TabBarItem & { badgeLabel?: string })[] => {
    const pending = nativeTabs ? 0 : pendingSummary().count;
    const chats = {
      title: tr('Chats'),
      icon: 'bubble.left.and.bubble.right',
      selectedIcon: 'bubble.left.and.bubble.right.fill',
    };
    return [
      ...(nativeTabs
        ? [
            {
              title: 'Baka',
              icon: <TabIcon svg={bakaTabSvg} />,
              selectedIcon: <TabIcon svg={bakaSelectedSvg} />,
            },
            chats,
          ]
        : [
            chats,
            {
              title: tr('Pending'),
              icon: pending > 0 ? 'tray.full' : 'tray',
              selectedIcon: pending > 0 ? 'tray.full.fill' : 'tray.fill',
              badge: pendingBadge(),
              badgeLabel: pendingStatus(),
            },
          ]),
      {
        title: tr('Settings'),
        icon: 'gearshape',
        selectedIcon: 'gearshape.fill',
      },
    ];
  };

  const stacks = nativeTabs ? [homeNav, chatsNav, settingsNav] : [chatsNav, homeNav, settingsNav];
  const handleTabChange = (index: number) => {
    if (index === activeTab()) {
      const stack = stacks[index];
      if (stack.routes().length > 1) {
        clearPendingDeepLink();
        stack.popToRoot();
      }
      return;
    }
    clearPendingDeepLink();
    selectTab(index);
    hapticSelection();
  };

  function owned(item: ScopedSession): ScopedSession {
    const localId = offlineHost(hostById(item.rootId))?.id;
    return localId ? { ...item, localId } : item;
  }
  const scoped = (rootId: string, hostName: string, session: AgentSession): ScopedSession => ({
    key: rootId + '::' + session.id,
    rootId,
    hostName,
    session,
  });
  const observeSession = async (rootId: string, sessionId: string, hostName: string) => {
    const { session } = await hostQuery<AgentObservation>(
      'agent',
      'observe',
      { sessionId },
      rootId,
    );
    if (session.id !== sessionId) throw new Error(tr('Could not open the conversation.'));
    return scoped(rootId, hostName, session);
  };

  let openRequest = 0;
  const openConversation = (
    rootId: string,
    sessionId: string,
    hostName: string,
    known: ScopedSession | undefined,
    {
      pending,
      fromCatalogRoot,
      afterClose,
      stillSelected,
      replace,
      replaceMirror,
      link,
    }: {
      pending?: InboxRoute;
      fromCatalogRoot?: boolean;
      afterClose?: Promise<void>;
      stillSelected?: () => boolean;
      replace?: boolean;
      replaceMirror?: MirrorDetail;
      link?: SessionLink;
    } = {},
  ) => {
    if (!link && !replaceMirror) clearPendingDeepLink();
    const request = ++openRequest;
    const inHome =
      nativeTabs &&
      activeTab() === homeTab &&
      !fromCatalogRoot &&
      (!link || link.sourceRoot !== undefined) &&
      (pending !== undefined ||
        replaceMirror !== undefined ||
        homeNav.routes().at(-1)?.name === 'chat');
    const nav = inHome ? homeNav : chatsNav;
    const routes = nav.routes();
    const inboxRoutes = pending ? homeNav.routes() : undefined;
    const tab = tabEpoch;
    const generation = activeHostInfo(rootId)?.generation;
    const current = () =>
      request === openRequest &&
      (!stillSelected || stillSelected()) &&
      tab === tabEpoch &&
      nav.routes() === routes &&
      (!inboxRoutes ||
        (activeTab() === homeTab &&
          inboxRoutes.at(-1) === pending &&
          homeNav.routes() === inboxRoutes)) &&
      activeHostInfo(rootId)?.generation === generation;
    if (!current()) return;
    void (async () => {
      if (afterClose) {
        await afterClose;
        if (!current()) return;
      }
      const item =
        known && (generation == null || !catalogHeadDeferred(rootId))
          ? known
          : await observeSession(rootId, sessionId, hostName);
      if (!current()) return;
      const parentRoutes =
        (pending && !inHome) || fromCatalogRoot || (link && !link.sourceRoot)
          ? routes.slice(0, 1)
          : replace || replaceMirror
            ? routes.slice(0, -1)
            : routes;
      if (
        generation == null &&
        hasOfflineMirror(hostById(rootId)) &&
        (platform.os !== 'ios' || item.session.kind === 'room')
      ) {
        if (link) closeCodeBlock();
        nav.setRoutes([
          ...parentRoutes,
          { name: 'mirrorDetail', ref: { rootId, sessionId, kind: item.session.kind } },
        ]);
        selectTab(inHome ? homeTab : chatsTab);
        return;
      }
      let main: ScopedSession | undefined;
      const branch = item.session.branch;
      if (branch?.side && !link?.sourceRoot) {
        try {
          main = await observeSession(rootId, branch.sessionId, hostName);
        } catch (cause) {
          if (!current()) return;
          // An orphaned or inaccessible source must not prevent reading the side question.
          console.warn('Side question source is unavailable', cause);
        }
      }
      if (!current()) return;
      if (link) closeCodeBlock();
      const destination: ChatsRoute = { name: 'chat', item: owned(item), main };
      if (replace && !pending && !fromCatalogRoot && !link && !replaceMirror) {
        nav.setRoutes(
          replaceMemberRoutes(routes, item, main, (chatItem, opts) => ({
            name: 'chat',
            item: owned(chatItem),
            ...(opts?.main ? { main: opts.main } : {}),
            ...(opts?.syntheticMain ? { syntheticMain: true } : {}),
          })),
        );
      } else if (parentRoutes === routes && !main) {
        nav.push(destination);
      } else {
        nav.setRoutes([
          ...parentRoutes,
          ...(main && !replaceMirror
            ? [{ name: 'chat', item: owned(main), syntheticMain: true } as const]
            : []),
          destination,
        ]);
      }
      selectTab(inHome ? homeTab : chatsTab);
    })()
      .catch((cause) => {
        if (current())
          showToast(
            link
              ? tr('Could not open the conversation.')
              : cause instanceof Error
                ? cause.message
                : String(cause),
          );
      })
      .finally(() => {
        if (link && currentDeepLink() === link) clearDeepLink();
      });
  };

  const followSessionLink = (link: SessionLink) => {
    const request = ++openRequest;
    const hosts = savedHosts();
    const eligible = (host: (typeof hosts)[number]) =>
      link.binding !== undefined
        ? host.rootId === link.rootId && notificationBinding(host) === link.binding
        : allowsSessionHost(link, host);
    const paired = hosts.filter(eligible);
    const fail = () => {
      if (currentDeepLink() !== link) return;
      clearDeepLink();
      showToast(tr('Could not open the conversation.'));
    };
    if (!paired.length || isPairingModalOpen()) return fail();
    const tab = tabEpoch;
    const chats = chatsNav.routes();
    const inbox = homeNav.routes();
    const settings = settingsNav.routes();
    let disposed = false;
    const unchanged = () =>
      !disposed &&
      !isPairingModalOpen() &&
      tabEpoch === tab &&
      chatsNav.routes() === chats &&
      homeNav.routes() === inbox &&
      settingsNav.routes() === settings;
    const implicit = !link.rootId && hosts.length === 1;
    const selected = signal(implicit ? paired[0]!.rootId : link.rootId);
    if (!selected()) {
      choosingLinkHost.update((count) => count + 1);
      void AlertDialog.show({
        title: tr('Open Conversation'),
        presentation: 'actionSheet',
        actions: [
          ...paired.map(({ rootId, hostName }) => ({
            id: rootId,
            label: hostName + ' · ' + rootId.slice(0, 8),
          })),
          { id: 'cancel', label: tr('Cancel'), role: 'cancel' },
        ],
      }).then(
        ({ action }) => {
          choosingLinkHost.update((count) => count - 1);
          if (currentDeepLink() !== link) return;
          if (action && action !== 'cancel') selected.set(action);
          else clearDeepLink();
        },
        (cause) => {
          choosingLinkHost.update((count) => count - 1);
          fail();
          console.warn('Could not choose a computer', cause);
        },
      );
    }
    let openingGeneration: number | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    cleanup(() => {
      disposed = true;
      clearTimeout(timer);
    });
    effect(() => {
      if (currentDeepLink() !== link) return;
      if (!unchanged() || (openingGeneration === undefined && request !== openRequest))
        return clearDeepLink();
      const rootId = selected();
      if (!rootId) return;
      const host = hostById(rootId);
      if (
        (implicit && savedHosts().length !== 1) ||
        !host ||
        !eligible(host) ||
        !paired.some((h) => h.rootId === rootId && h.peerId === host.peerId)
      )
        return fail();
      timer ??= setTimeout(fail, 15_000);
      const state = hostConnectionState(rootId);
      if (openingGeneration !== undefined) {
        if (state.status !== 'connected' || state.connection.generation !== openingGeneration)
          fail();
        return;
      }
      if (
        state.status === 'connecting' ||
        ((state.status === 'offline' || state.status === 'error') && state.autoReconnect !== false)
      )
        return;
      if (state.status !== 'connected' || !hasAgentEndpoint(state.connection)) return fail();
      openingGeneration = state.connection.generation;
      untracked(() =>
        openConversation(rootId, link.sessionId, host.hostName, undefined, {
          link,
          stillSelected: () => currentDeepLink() === link && unchanged(),
        }),
      );
    });
  };

  const openRootLink = (target: 'activity' | 'chats' | 'newChat' | 'pending') => {
    openRequest++;
    untracked(() => {
      runningOpen.set(false);
      if (isPairingModalOpen() && !isPairingBusy() && !currentPendingTicket()) {
        closeAddComputerFlow();
      }
      chatSelection.set(null);
      if (target === 'pending') return showPending();
      if (chatsNav.routes().length > 1) chatsNav.popToRoot();
      selectTab(chatsTab);
      const compose = target === 'newChat';
      const open = compose && canCompose();
      newChatOpen.set(open);
      if (compose && !open && !isPairingModalOpen()) openAddComputerFlow();
    });
  };

  const launchRoutes = homeNav.routes();
  effect(() => {
    const link = currentDeepLink();
    if (!link || link.target === 'scan') return;
    if (link.target === 'restoreMirror') {
      const server = joinedServer();
      if (
        server?.generation !== link.generation ||
        server.sync === 'accessDenied' ||
        server.sync === 'unavailable' ||
        homeNav.routes() !== launchRoutes ||
        isPairingModalOpen() ||
        runningOpen()
      )
        return clearDeepLink();
      if (server.sync !== 'ready') return;
      return batch(() => {
        const rootId = resumeConversation(link.saved, server);
        if (nativeTabs && rootId) homeNav.replace({ name: 'baka', rootId });
      });
    }
    if (link.target === 'session') return untracked(() => followSessionLink(link));
    if (link.target === 'newChat') {
      return untracked(() => {
        const request = ++openRequest;
        const tab = tabEpoch;
        const initialTab = activeTab();
        const chats = chatsNav.routes();
        const inbox = homeNav.routes();
        const settings = settingsNav.routes();
        const pairing = isPairingModalOpen();
        const sheet = newChatOpen();
        const running = runningOpen();
        followNewChatLink({
          link,
          currentLink: currentDeepLink,
          clearLink: clearDeepLink,
          isConnecting: () => hostListStatus(scopedHosts()) === 'connecting',
          unchanged: () =>
            request === openRequest &&
            tabEpoch === tab &&
            activeTab() === initialTab &&
            chatsNav.routes() === chats &&
            homeNav.routes() === inbox &&
            settingsNav.routes() === settings &&
            (!isPairingModalOpen() || pairing) &&
            (!newChatOpen() || sheet) &&
            (!runningOpen() || running),
          open: () => {
            closeCodeBlock();
            clearDeepLink();
            openRootLink('newChat');
          },
          effect,
          cleanup,
          untracked,
        });
      });
    }
    closeCodeBlock();
    clearDeepLink();
    if (link.target === 'server' || link.target === 'roomInvite') {
      untracked(() => {
        if (isPairingModalOpen()) closeAddComputerFlow();
        const confirmation =
          link.target === 'server'
            ? ({ name: 'server', invitation: link.invitation } as const)
            : ({ name: 'roomInvite', uri: link.uri } as const);
        if (chatsNav.routes().at(-1)?.name === link.target) chatsNav.replace(confirmation);
        else chatsNav.push(confirmation);
        selectTab(chatsTab);
      });
    } else if (link.target === 'activity' || link.target === 'chats' || link.target === 'pending')
      openRootLink(link.target);
    else if (link.target === 'settings') selectTab(2);
  });

  const openMirrorSession = (ref: SessionRef, replace?: MirrorDetail) => {
    if (hasAgentEndpoint(activeHostInfo(ref.rootId))) {
      openConversation(
        ref.rootId,
        ref.sessionId,
        hostById(ref.rootId)?.hostName ?? ref.rootId,
        undefined,
        {
          stillSelected: replace && (() => stacks[activeTab()].routes().at(-1) === replace),
          replaceMirror: replace,
        },
      );
    } else if (!replace) {
      chatsNav.push({ name: 'mirrorDetail', ref });
    }
  };

  const wireSide = (
    main: ScopedSession,
    session: AgentSession,
    zoomSource?: string,
  ): ChatsRoute => ({
    zoomSource,
    name: 'chat',
    item: scoped(main.rootId, main.hostName, session),
    main,
  });

  const conversationRoot = () => {
    if (!nativeTabs) return;
    const route = stacks[activeTab()].routes().at(-1);
    return route?.name === 'chat' ? route.item.rootId : undefined;
  };
  const compose = () => {
    clearPendingDeepLink();
    const rootId = conversationRoot();
    if (rootId || canCompose()) newChatOpen.set(true);
    else openAddComputerFlow();
  };
  const chatsCovered = () =>
    newChatOpen() ||
    Boolean(choosingLinkHost()) ||
    runningOpen() ||
    isPairingModalOpen() ||
    codeBlockOpen() ||
    currentDeepLink()?.target === 'session';
  const catalogRows = signal<ChatListRows>();
  const openFromCatalog = (item: ScopedSession) =>
    openConversation(item.rootId, item.session.id, item.hostName, item, { fromCatalogRoot: true });
  const newChatSheet = () => (
    <NewChatSheet
      open={newChatOpen()}
      preferredRootId={conversationRoot()}
      onClose={() => newChatOpen.set(false)}
      onCreated={(item) => {
        if (conversationRoot()) openConversation(item.rootId, item.session.id, item.hostName, item);
        else openFromCatalog(item);
      }}
    />
  );
  const joinedRoomRoute = (room: JoinedRoom, computer: RoomComputer) => {
    const connection = activeHostInfo(room.rootId);
    if (
      room.rootId === computer.rootId &&
      hasAgentEndpoint(connection) &&
      computer.matches(hostById(room.rootId), connection?.generation)
    )
      return { name: 'joinedRoom' as const, room, computer };
  };
  const conversationPage = (route: ChatsRoute, nav: typeof chatsNav, tab: number) => {
    const home = nav === homeNav;
    if (route.name === 'pending' || route.name === 'review') return inboxPage(route);
    if (route.name === 'automations') {
      const active = () =>
        activeTab() === tab &&
        nav.routes().at(-1) === route &&
        !chatsCovered() &&
        !currentDeepLink();
      const openRoom = async (sessionId: string) => {
        const { rootId } = route.scope;
        const generation = activeHostInfo(rootId)?.generation;
        if (!active() || generation === undefined) return;
        const request = ++openRequest;
        const current = () =>
          request === openRequest && active() && activeHostInfo(rootId)?.generation === generation;
        try {
          const item = await observeSession(
            rootId,
            sessionId,
            hostById(rootId)?.hostName ?? rootId,
          );
          if (!current()) return;
          if (item.session.kind !== 'room') return showToast(tr('Unavailable'));
          nav.push({ name: 'chat', item });
        } catch (cause) {
          if (current()) showToast(cause instanceof Error ? cause.message : String(cause));
        }
      };
      return (
        <AutomationsScreen
          scope={route.scope}
          active={active}
          onOpenRoom={openRoom}
          onBack={() => nav.pop()}
        />
      );
    }
    if (route.name === 'baka')
      return (
        <BakaHome
          feedback={feedback()}
          rootId={route.rootId}
          active={() =>
            activeTab() === homeTab &&
            homeNav.routes().at(-1) === route &&
            !chatsCovered() &&
            !currentDeepLink()
          }
          chats={() => openRootLink('chats')}
          settings={() => handleTabChange(2)}
          choose={switchComputer}
          onOpenAutomations={(rootId) => nav.push({ name: 'automations', scope: { rootId } })}
          pending={() => showPending()}
          open={(item) => homeNav.replace({ name: 'chat', item: owned(item) })}
        />
      );
    if (route.name === 'roomInvite') {
      return (
        <RoomInviteScreen
          uri={route.uri}
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          back={() => nav.pop()}
          open={(room, computer) => {
            const destination = joinedRoomRoute(room, computer);
            if (!destination) return;
            const routes = nav.routes();
            const previous = routes.at(-2);
            if (
              previous?.name === 'joinedRoom' &&
              previous.room.rootId === room.rootId &&
              previous.room.membershipId === room.membershipId
            ) {
              if (
                previous.computer.matches(
                  hostById(room.rootId),
                  activeHostInfo(room.rootId)?.generation,
                )
              )
                nav.pop();
              else nav.setRoutes([...routes.slice(0, -2), destination]);
            } else nav.replace(destination);
          }}
        />
      );
    }
    if (route.name === 'joinedRoom') {
      return (
        <JoinedRoomScreen
          room={route.room}
          computer={route.computer}
          onOpenMember={(id) => {
            const { rootId } = route.room;
            openConversation(rootId, id, hostById(rootId)!.hostName, undefined);
          }}
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          back={() => nav.remove(route)}
        />
      );
    }
    if (route.name === 'server') {
      return (
        <ServerEnrollmentScreen
          invitation={route.invitation}
          backLabel={tr('Chats')}
          close={() => nav.remove(route)}
        />
      );
    }
    if (route.name === 'sideDraft') {
      const { request } = route;
      return (
        <ChatScreen
          item={request.main}
          active={() => nav.routes().at(-1) === route}
          onBack={() => nav.pop()}
          onOpenNote={(noteId) =>
            nav.push({
              name: 'notes',
              rootId: request.main.rootId,
              noteId,
              backLabel: tr('Side Question'),
            })
          }
          pendingSide={{
            request,
            onConnectionChanged: () => nav.remove(route),
            onForked: (session, question, quotes, observed) => {
              const { rootId } = request.main;
              seedSideDraft(rootId, session.id, question, quotes);
              if (activeHostInfo(rootId)?.generation !== request.generation) return;
              // Only the accepted fork receipt submits the first question, never route mount.
              const side = wireSide({ ...request.main, session: observed.session }, session);
              if (nav.routes().at(-1) === route) nav.replace(side);
              void sendDraft(
                rootId,
                session.id,
                observed.session.backend ?? observed.rememberedBackend ?? null,
                () =>
                  activeTab() === tab &&
                  nav.routes().at(-1) === side &&
                  activeHostInfo(rootId)?.generation === request.generation,
              );
            },
          }}
        />
      );
    }
    if (route.name === 'mirror' || route.name === 'mirrorDetail') {
      return (
        <MirrorPage
          ref={route.name === 'mirrorDetail' ? route.ref : undefined}
          rootId={route.name === 'mirrorDetail' ? route.ref.rootId : route.rootId}
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          back={() => nav.pop()}
          open={openMirrorSession}
          live={(ref) => {
            if (route.name === 'mirrorDetail') openMirrorSession(ref, route);
          }}
        />
      );
    }
    if (route.name === 'notes')
      return (
        <NotesScreen
          target={route}
          backLabel={route.backLabel}
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          onOpen={(noteId) => nav.push({ name: 'notes', rootId: route.rootId, noteId })}
          onOpenAllNotes={
            route.noteId ? () => nav.push({ name: 'notes', rootId: route.rootId }) : undefined
          }
          onBack={() => nav.pop()}
        />
      );
    if (route.name === 'chat') {
      return (
        <ChatScreen
          covered={chatsCovered()}
          onOpenAutomations={(scope) =>
            nav.push({
              name: 'automations',
              scope:
                scope.sessionId && !scope.room
                  ? { ...scope, executor: route.item.session.backend?.kind === 'executor' }
                  : scope,
            })
          }
          onNewChat={compose}
          onShowChats={() => openRootLink('chats')}
          bakaHome={
            home && nav.routes()[0] === route
              ? {
                  feedback,
                  switchComputer,
                  pending: () => showPending(),
                  settings: () => handleTabChange(2),
                }
              : undefined
          }
          onStepChat={(step) => {
            const rows = catalogRows();
            if (!rows) return;
            const next = adjacentChat(rows.visible(), route.item.key, step);
            if (next) openFromCatalog(next);
          }}
          item={route.item}
          backToChat={nav.routes().indexOf(route) > 1}
          mainChat={route.main}
          zoomSource={route.zoomSource}
          onBack={() => nav.pop()}
          onOpenNote={(noteId) =>
            nav.push({
              name: 'notes',
              rootId: route.item.rootId,
              noteId,
              backLabel: tr('Chat'),
            })
          }
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          onAskSideQuestion={(request) => nav.push({ name: 'sideDraft', request })}
          onBakaRestarted={(item) => nav.replace({ name: 'chat', item: owned(item) })}
          onHomeRoom={({ homeRoom, homeRoomSessionId }) => {
            if (!homeRoom || !homeRoomSessionId) return;
            const { rootId, hostName } = route.item;
            const previous = nav.routes().at(-2);
            if (homeRoom.kind === 'local') {
              if (
                previous?.name === 'chat' &&
                previous.item.rootId === rootId &&
                previous.item.session.id === homeRoomSessionId
              )
                return nav.pop();
              openConversation(
                rootId,
                homeRoomSessionId,
                hostName,
                findScopedSession(rootId, homeRoomSessionId),
                { replace: true },
              );
              return;
            }
            const joined = joinedRoomForMember(rootId, homeRoom.membershipId);
            if (!joined) return showToast(tr('Unavailable'));
            if (
              previous?.name === 'joinedRoom' &&
              previous.room.rootId === rootId &&
              previous.room.membershipId === homeRoom.membershipId &&
              previous.computer.scope === joined.computer.scope
            )
              return nav.pop();
            const destination = joinedRoomRoute(joined.room, joined.computer);
            if (destination) nav.replace(destination);
          }}
          onFamily={(target, zoomSource) => {
            const { rootId, hostName } = route.item;
            if (target.kind === 'parent' || target.kind === 'member') {
              const targetRootId = target.kind === 'member' ? target.rootId : rootId;
              let targetHostName = hostName;
              if (targetRootId !== rootId) {
                const targetHost = hostById(targetRootId);
                if (!targetHost) {
                  showToast(tr('Unavailable'));
                  return;
                }
                targetHostName = targetHost.hostName;
              }
              openConversation(
                targetRootId,
                target.id,
                targetHostName,
                findScopedSession(targetRootId, target.id),
                {
                  replace: target.kind === 'member' && target.replace,
                },
              );
            } else
              nav.push({
                name: 'chat',
                item: scoped(rootId, hostName, target.session),
                zoomSource,
              });
          }}
          onOpenSideQuestion={(main, session, zoomSource) =>
            nav.push(wireSide(main, session, zoomSource))
          }
          onOpenProjectFiles={(item, fileDragScope) =>
            nav.push({ name: 'files', item, fileDragScope })
          }
        />
      );
    }
    if (route.name === 'files') {
      return (
        <ProjectFilesScreen
          fileDragScope={route.fileDragScope}
          active={() => {
            const routes = nav.routes();
            const chat = routes.at(-2);
            return (
              activeTab() === tab &&
              routes.at(-1) === route &&
              chat?.name === 'chat' &&
              chat.item.rootId === route.item.rootId &&
              chat.item.session.id === route.item.session.id
            );
          }}
          item={route.item}
          onBack={() => nav.pop()}
          onOpenDiff={(file, zoomSource) =>
            nav.push({ name: 'diff', item: route.item, file, zoomSource })
          }
          onQuotedBackToChat={() => nav.pop()}
        />
      );
    }
    if (route.name === 'diff') {
      return (
        <DiffScreen
          active={() => activeTab() === tab && nav.routes().at(-1) === route}
          rootId={route.item.rootId}
          sessionId={route.item.session.id}
          canQuote={route.item.session.kind !== 'room'}
          file={route.file}
          zoomSource={route.zoomSource}
          onBack={() => nav.pop()}
          onQuotedBackToChat={() => nav.pop(2)}
        />
      );
    }
    return (
      <ChatListScreen
        active={() => activeTab() === tab && nav.routes().at(-1) === route}
        bottomPadding={rootBottomPadding()}
        selectedChats={chatSelection}
        hasBakaTab={nativeTabs}
        covered={chatsCovered()}
        onNewChat={compose}
        registerRows={(rows) => {
          catalogRows.set(rows);
          return () => {
            if (untracked(catalogRows) === rows) catalogRows.set(undefined);
          };
        }}
        onOpenJoinedRoom={(room, computer, generation) => {
          if (activeHostInfo(room.rootId)?.generation !== generation) return;
          const destination = joinedRoomRoute(room, computer);
          if (destination) nav.push(destination);
        }}
        onOpenLocal={(ref) => {
          const item = localItem(ref);
          if (item) nav.push({ name: 'chat', item });
        }}
        onOpenMirror={(rootId) => nav.push({ name: 'mirror', rootId })}
        onOpenSession={(item, stillSelected) =>
          openConversation(item.rootId, item.session.id, item.hostName, item, {
            stillSelected,
          })
        }
      />
    );
  };

  const chatsPage = (route: ChatsRoute) => conversationPage(route, chatsNav, chatsTab);
  const homePage = (route: ChatsRoute) => conversationPage(route, homeNav, homeTab);
  const inboxPage = (route: InboxRoute) => {
    if (route.name === 'review') {
      return (
        <ReviewDetailScreen
          active={() => activeTab() === homeTab && homeNav.routes().at(-1) === route}
          item={route.item}
          onBack={() => homeNav.remove(route)}
          onOpenConversation={(rootId, sessionId, hostName) =>
            openConversation(rootId, sessionId, hostName, findScopedSession(rootId, sessionId), {
              pending: route,
            })
          }
        />
      );
    }
    return (
      <InboxScreen
        active={() => activeTab() === homeTab && homeNav.routes().at(-1) === route}
        bottomPadding={rootBottomPadding()}
        onOpenConversation={(rootId, sessionId, hostName) =>
          openConversation(rootId, sessionId, hostName, findScopedSession(rootId, sessionId), {
            pending: route,
          })
        }
        onOpenItem={(item) => homeNav.push({ name: 'review', item })}
      />
    );
  };

  const settingsPage = (route: SettingsRoute) => {
    if (route.name === 'scan')
      return (
        <ScanScreen
          onOpenLog={() => settingsNav.push({ name: 'networkLog' })}
          mode={route.purpose}
          onBack={() => settingsNav.pop()}
          onPasteInvitation={() => settingsNav.pop()}
          onServerInvite={(invitation) =>
            settingsNav.setRoutes([
              ...settingsNav.routes().slice(0, -2),
              { name: 'server', invitation },
            ])
          }
        />
      );
    if (route.name === 'networkLog')
      return (
        <NetworkLogScreen
          volume={route.volume}
          onOpen={(volume) => settingsNav.push({ name: 'networkLog', volume })}
          onBack={() => settingsNav.pop()}
        />
      );
    if (route.name === 'notifications')
      return <NotificationsSettingsScreen onBack={() => settingsNav.pop()} />;
    if (route.name === 'serverSettings')
      return (
        <ServerSettingsScreen
          back={() => settingsNav.pop()}
          replace={() => settingsNav.push({ name: 'server' })}
        />
      );
    if (route.name === 'server')
      return (
        <ServerEnrollmentScreen
          invitation={route.invitation}
          scan={() => settingsNav.push({ name: 'scan', purpose: 'server' })}
          backLabel={joinedServer() ? tr('Maka Server') : tr('Settings')}
          close={() => settingsNav.remove(route)}
        />
      );

    const active = () =>
      !isPairingModalOpen() && activeTab() === 2 && settingsNav.routes().at(-1) === route;
    if (route.name === 'automations')
      return (
        <AutomationsScreen
          scope={route.scope}
          active={active}
          onOpenRoom={(sessionId) => {
            const { rootId } = route.scope;
            openConversation(rootId, sessionId, hostById(rootId)?.hostName ?? rootId, undefined, {
              stillSelected: active,
            });
          }}
          onBack={() => settingsNav.pop()}
        />
      );
    if (route.name === 'notes')
      return (
        <NotesScreen
          target={route}
          active={() => activeTab() === 2 && settingsNav.routes().at(-1) === route}
          onOpen={(noteId) => settingsNav.push({ ...route, noteId })}
          onBack={() => settingsNav.pop()}
        />
      );
    if (route.name === 'computer') {
      return (
        <ComputerSettingsScreen
          rootId={route.rootId}
          onOpenNotes={openNotes}
          onOpenAutomations={
            nativeTabs
              ? undefined
              : (rootId) => settingsNav.push({ name: 'automations', scope: { rootId } })
          }
          onBack={() => settingsNav.remove(route)}
          onOpen={(domain, rootId) =>
            settingsNav.push({
              name: 'hostSetting',
              domain,
              rootId,
              backLabel: hostById(rootId)?.hostName,
            })
          }
        />
      );
    }
    const back = () => settingsNav.pop();
    if (route.name === 'providers') {
      return (
        <ProviderPicker
          active={active}
          rootId={route.rootId}
          backLabel={tr('Models & Connections')}
          onBack={back}
          catalog={route.catalog}
          onSelect={(provider, catalog) =>
            settingsNav.push({
              name: 'connection',
              rootId: route.rootId,
              target: { provider, catalog },
              backLabel: tr('Provider'),
            })
          }
        />
      );
    }
    if (route.name === 'connection') {
      return (
        <ConnectionFormScreen
          active={active}
          rootId={route.rootId}
          onBack={back}
          target={route.target}
          backLabel={route.backLabel ?? tr('Models & Connections')}
          version={modelSettingsRevision()}
          onChanged={modelSettingsChanged}
          openModel={(connectionId, connectionName, modelId) =>
            settingsNav.push({
              name: 'model',
              rootId: route.rootId,
              connectionId,
              connectionName,
              modelId,
            })
          }
        />
      );
    }
    if (route.name === 'model') {
      return (
        <ConnectionModelScreen
          active={active}
          rootId={route.rootId}
          onBack={back}
          backLabel={route.connectionName}
          connectionId={route.connectionId}
          modelId={route.modelId}
          onSaved={modelSettingsChanged}
        />
      );
    }
    if (route.name === 'promptTemplates')
      return (
        <PromptTemplatesSettingsScreen
          rootId={route.rootId}
          active={active}
          onBack={back}
          target={route.target}
          open={(target) =>
            settingsNav.push({ name: 'promptTemplate', rootId: route.rootId, target })
          }
        />
      );
    if (route.name === 'promptTemplate')
      return (
        <PromptTemplateEditor
          rootId={route.rootId}
          active={active}
          onBack={back}
          target={route.target}
        />
      );
    if (route.name === 'memory')
      return (
        <MemoryEditor rootId={route.rootId} active={active} onBack={back} target={route.target} />
      );
    if (route.name === 'role')
      return (
        <RoleEditor rootId={route.rootId} active={active} onBack={back} target={route.target} />
      );
    if (route.name === 'plugin')
      return (
        <PluginDetailScreen
          rootId={route.rootId}
          active={active}
          onBack={back}
          instance={route.instance}
        />
      );
    if (route.name === 'mcpServer')
      return (
        <McpServerEditor
          rootId={route.rootId}
          active={active}
          onBack={back}
          target={route.target}
        />
      );
    if (route.name === 'skill')
      return (
        <SkillDetailScreen
          rootId={route.rootId}
          active={active}
          onBack={back}
          target={route.target}
        />
      );
    if (route.name === 'hostSetting') {
      const backLabel = route.backLabel ?? tr('Settings');
      switch (route.domain) {
        case 'memory':
          return (
            <MemorySettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
              open={(target) => settingsNav.push({ name: 'memory', rootId: route.rootId, target })}
            />
          );
        case 'roles':
          return (
            <RolesSettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
              open={(target) => settingsNav.push({ name: 'role', rootId: route.rootId, target })}
            />
          );
        case 'channels':
          return (
            <ChannelsSettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
            />
          );
        case 'plugins':
          return (
            <PluginsSettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
              open={(instance) =>
                settingsNav.push({ name: 'plugin', rootId: route.rootId, instance })
              }
            />
          );
        case 'mcp':
          return (
            <McpSettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
              open={(target) =>
                settingsNav.push({ name: 'mcpServer', rootId: route.rootId, target })
              }
            />
          );
        case 'skills':
          return (
            <SkillsSettingsScreen
              rootId={route.rootId}
              active={active}
              onBack={back}
              backLabel={backLabel}
              open={(target) => settingsNav.push({ name: 'skill', rootId: route.rootId, target })}
            />
          );
        case 'general':
          return (
            <GeneralSettingsScreen
              openTemplates={(target) =>
                settingsNav.push({ name: 'promptTemplates', rootId: route.rootId, target })
              }
              active={active}
              rootId={route.rootId}
              onBack={back}
              backLabel={backLabel}
            />
          );
        case 'models':
          return (
            <ModelsSettingsScreen
              active={active}
              rootId={route.rootId}
              onBack={back}
              backLabel={backLabel}
              revision={modelSettingsRevision()}
              onChanged={modelSettingsChanged}
              openConnection={(row) =>
                settingsNav.push({
                  name: 'connection',
                  rootId: route.rootId,
                  target: { connectionId: row.basis.connectionId },
                })
              }
              openProviders={(catalog) =>
                settingsNav.push({
                  name: 'providers',
                  rootId: route.rootId,
                  catalog,
                })
              }
            />
          );
        case 'network':
          return (
            <NetworkSettingsScreen
              active={active}
              rootId={route.rootId}
              onBack={back}
              backLabel={backLabel}
            />
          );
        case 'web_search':
          return (
            <WebSearchSettingsScreen
              active={active}
              rootId={route.rootId}
              onBack={back}
              backLabel={backLabel}
            />
          );
      }
    }
    return (
      <SettingsRootScreen
        bottomPadding={rootBottomPadding()}
        modelSettingsRevision={modelSettingsRevision()}
        onOpenLog={() => settingsNav.push({ name: 'networkLog' })}
        onOpenNotifications={() => settingsNav.push({ name: 'notifications' })}
        onOpenServer={() =>
          settingsNav.push(joinedServer() ? { name: 'serverSettings' } : { name: 'server' })
        }
        onOpenComputer={(rootId) => settingsNav.push({ name: 'computer', rootId })}
      />
    );
  };

  if (nativeTabs) {
    const placement = signal<TabAccessoryPlacement>('none');
    const accessoryVisible = computed(() => {
      if (activeTab() === homeTab || keyboardFrame().height || isPairingModalOpen()) return false;
      const running = runningChats();
      if (
        activeTab() === chatsTab &&
        running.length === 1 &&
        catalogRows()?.hasRunning(running[0].key)
      )
        return false;
      return running.length > 0;
    });
    effect(() => {
      if (!accessoryVisible() || runningChats().length < 2 || selectingChats())
        runningOpen.set(false);
    });
    // Capture the request at selection, not after dismissal. The pill may
    // disappear as work finishes while UIKit is returning to its source.
    let resumeOpening: (() => void) | undefined;
    const openRunning = (item: ScopedSession, afterClose?: Promise<void>) => {
      const origin = stacks[activeTab()];
      const routes = origin.routes();
      clearPendingDeepLink();
      openConversation(item.rootId, item.session.id, item.hostName, item, {
        fromCatalogRoot: true,
        afterClose,
        stillSelected: () => origin.routes() === routes && !selectingChats(),
      });
    };
    return (
      <>
        <TabView
          testID="main-tab-bar"
          style={{ flex: 1, backgroundColor: token('grouped-bg') }}
          items={tabItems()}
          selectedIndex={activeTab()}
          tabBarHidden={selectingChats() || activeTab() === homeTab}
          minimizeBehavior="never"
          onChange={({ index }) => handleTabChange(index)}
          onReselect={({ index }) => handleTabChange(index)}
          accessory={
            accessoryVisible() ? (
              <RunningChatsAccessory
                placement={placement()}
                expanded={runningOpen()}
                onExpand={() => runningOpen.set(true)}
                onOpen={openRunning}
              />
            ) : undefined
          }
          onAccessoryPlacementChange={({ placement: next }) => placement.set(next)}
        >
          <NavStack state={homeNav} style={{ flex: 1 }}>
            {homePage}
          </NavStack>
          <NavStack state={chatsNav} style={{ flex: 1 }}>
            {chatsPage}
          </NavStack>
          <NavStack state={settingsNav} style={{ flex: 1 }}>
            {settingsPage}
          </NavStack>
        </TabView>
        {newChatSheet()}
        <RunningChatsSheet
          open={runningOpen()}
          close={() => runningOpen.set(false)}
          onClose={() => {
            resumeOpening?.();
            resumeOpening = undefined;
          }}
          choose={(item) => {
            if (resumeOpening) return;
            const closed = new Promise<void>((resolve) => {
              resumeOpening = resolve;
            });
            openRunning(item, closed);
            runningOpen.set(false);
          }}
        />
      </>
    );
  }

  const tabStyle = (index: number) => ({
    flex: 1,
    display: activeTab() === index ? ('flex' as const) : ('none' as const),
  });
  return (
    <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
      {newChatSheet()}
      <NavStack state={chatsNav} style={tabStyle(0)}>
        {chatsPage}
      </NavStack>
      <NavStack state={homeNav} style={tabStyle(1)}>
        {homePage}
      </NavStack>
      <NavStack state={settingsNav} style={tabStyle(2)}>
        {settingsPage}
      </NavStack>
      <If
        when={
          !selectingChats() && !keyboardFrame().height && stacks[activeTab()].routes().length === 1
        }
      >
        <View
          testID="main-tab-bar"
          style={{
            position: 'absolute',
            left: 0,
            right: 0,
            bottom: 0,
            height: tabHeight() + insets().bottom,
            paddingBottom: insets().bottom,
            paddingLeft: insets().left,
            paddingRight: insets().right,
            backgroundColor: token('surface'),
            borderTopWidth: 0.5,
            borderTopColor: token('separator'),
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'space-around',
          }}
        >
          <Each of={tabItems()} key={(item) => item.title}>
            {(item, index) => (
              <Button
                accessibilityState={{ selected: activeTab() === index() }}
                accessibilityLabel={[item().title, item().badgeLabel ?? item().badge]
                  .filter(Boolean)
                  .join(', ')}
                onPress={() => handleTabChange(index())}
                style={{
                  flex: 1,
                  height: tabHeight(),
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexDirection: 'row',
                  gap: 4,
                }}
              >
                <Text
                  style={{
                    ...type.footnote,
                    fontWeight: activeTab() === index() ? '600' : '400',
                    color:
                      activeTab() === index() ? token('glass-accent') : token('muted-foreground'),
                  }}
                >
                  {item().title}
                </Text>
                <If when={item().badge}>
                  <Text
                    style={{
                      ...type.caption,
                      fontWeight: '700',
                      color: token('glass-accent'),
                    }}
                  >
                    {item().badge}
                  </Text>
                </If>
              </Button>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function MirrorPage(props: {
  ref?: SessionRef;
  rootId?: string;
  active(): boolean;
  back(): void;
  open(ref: SessionRef): void;
  live(ref: SessionRef): void;
}) {
  const transcriptTitle = signal('');
  effect(() => {
    const ref = props.ref;
    if (ref && props.active() && hasAgentEndpoint(activeHostInfo(ref.rootId)))
      untracked(() => props.live(ref));
  });
  const title = () => {
    if (props.ref) {
      return (
        transcriptTitle() ||
        findScopedSession(props.ref.rootId, props.ref.sessionId)?.session.title ||
        hostById(props.ref.rootId)?.hostName ||
        tr('Offline chats')
      );
    }
    if (props.rootId) return hostById(props.rootId)?.hostName ?? tr('Offline chats');
    return tr('Search across computers');
  };
  return (
    <NavPage
      style={{ flex: 1 }}
      title={title()}
      hidesBottomBarWhenPushed
      headerShadowVisible={false}
      header={
        <ScreenHeader
          title={title()}
          backLabel={props.ref ? tr('Back') : tr('Chats')}
          onBack={props.back}
        />
      }
    >
      <ServerMirror
        rootId={props.rootId}
        session={() => props.ref ?? null}
        open={props.open}
        onTitle={(next) => transcriptTitle.set(next)}
      />
    </NavPage>
  );
}

const LaunchMark = nativeComponent('MakaLaunchMark', { props: [] });

function LaunchSurface() {
  const visible = signal(true);
  const fade = createMotion();
  effect(() => {
    if (!isBootstrapped()) return;
    void fade.play('fadeOut', { duration: motion.fast }).then(() => visible.set(false));
  });
  return (
    <If when={visible()}>
      <LaunchMark
        accessibilityElementsHidden
        style={{
          position: 'absolute',
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          pointerEvents: 'none',
          backgroundColor: token('canvas'),
          ...fade.style,
        }}
      />
    </If>
  );
}

export function App() {
  const insets = safeAreaInsets();
  const pairingModalPresented = signal(false);
  effect(() => {
    if (!isPairingModalOpen() || !hasPairedHosts()) pairingModalPresented.set(false);
  });
  if (platform.os === 'ios') watchOffline(pruneOfflineDrafts);
  startHostPool();
  startSessionsStore();
  startInboxStore();
  effect(() => {
    void registerNotificationActions(tr('View request'), tr('Remind me in 10 minutes')).catch(
      (cause) => console.warn('iOS notifications', cause),
    );
  });
  startLiveActivityStore();
  startNotifications();

  return (
    <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
      <If when={isBootstrapped()}>
        <View style={{ flex: 1 }}>
          <If when={hostBootstrapError()}>
            <View style={{ paddingTop: insets().top + 16 }}>
              <BannerNotice tone="destructive" title={hostBootstrapError()!} />
            </View>
          </If>
          <If
            when={hasPairedHosts()}
            else={
              <View style={{ flex: 1 }}>
                <OnboardingFlow isModal={false} />
              </View>
            }
          >
            <View style={{ flex: 1 }}>
              <MainTabShell />
              <If when={!isPairingModalOpen()}>
                <CodeBlockModal />
              </If>
            </View>
            <Dialog
              open={isPairingModalOpen()}
              presentation="fullScreen"
              animation={reduceMotion() ? 'none' : 'slide'}
              accessibilityLabel={tr('Add Computer')}
              closeOnEscape={!isPairingBusy()}
              onOpen={() => pairingModalPresented.set(true)}
              onClose={() => pairingModalPresented.set(false)}
              onOpenChange={({ open }) => {
                if (!open) closeAddComputerFlow();
              }}
              style={{ flex: 1, backgroundColor: token('canvas') }}
            >
              <OnboardingFlow isModal sheetReady={() => !isAvailable || pairingModalPresented()} />
              <If when={isPairingModalOpen()}>
                <ToastOverlay />
              </If>
            </Dialog>
          </If>
        </View>
      </If>

      <If when={platform.os === 'ios'}>
        <LaunchSurface />
      </If>

      <If when={!(hasPairedHosts() && isPairingModalOpen())}>
        <ToastOverlay />
      </If>
    </View>
  );
}

function ToastOverlay() {
  const insets = safeAreaInsets();
  return (
    <Overlay
      style={{
        position: 'absolute',
        left: 0,
        right: 0,
        top: 0,
        alignItems: 'center',
        paddingTop: insets().top + 8,
        paddingLeft: Math.max(insets().left, spacing.pageX),
        paddingRight: Math.max(insets().right, spacing.pageX),
        pointerEvents: 'box-none',
      }}
    >
      <ToastStack placement="topCenter" style={{ width: 320, maxWidth: '100%' }}>
        <If when={currentToastMessage()}>
          <Toast
            onDismissRequest={dismissToast}
            style={{
              borderRadius: 14,
              borderCurve: 'continuous',
              backgroundColor: token('surface-elevated'),
              paddingHorizontal: 16,
              paddingVertical: 12,
            }}
          >
            <View onPress={dismissToast}>
              <Text
                style={{
                  ...type.subheadlineMedium,
                  color: token('foreground'),
                  textAlign: 'center',
                }}
              >
                {currentToastMessage()}
              </Text>
            </View>
            <If when={toastUndo()}>
              {(undo) => (
                <ActionButton
                  title={tr('Undo')}
                  variant="glassQuiet"
                  compact
                  minHeight={44}
                  onPress={() => {
                    const restore = undo();
                    dismissToast();
                    restore();
                  }}
                />
              )}
            </If>
          </Toast>
        </If>
      </ToastStack>
    </Overlay>
  );
}
