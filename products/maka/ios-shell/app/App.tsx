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

import { closeCodeBlock, CodeBlockModal } from './CodeBlockModal';
import { hasAgentEndpoint, hostQuery, type AgentObservation, type AgentSession } from './bridge';
import {
  cleanup,
  createMotion,
  effect,
  keyboardFrame,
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
import { isAvailable, TabBar, type TabBarItem } from 'nsh/mobile';
import { formatCount, tr } from './locale';
import { ChatListScreen } from './screens/chats/ChatListScreen';
import type { Selection } from './screens/chats/chatListSelection';
import { RunningChats } from './screens/chats/RunningChats';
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
import type { NotesTarget } from './state/notes';
import { AdvancedConnectSheet } from './screens/onboarding/AdvancedConnectSheet';
import { ConfirmDeviceScreen } from './screens/onboarding/ConfirmDeviceScreen';
import { ScanScreen } from './screens/onboarding/ScanScreen';
import { WelcomeScreen } from './screens/onboarding/WelcomeScreen';
import { ChannelsSettingsScreen } from './screens/settings/ChannelsSettingsScreen';
import { ComputerSettingsScreen } from './screens/settings/ComputerSettingsScreen';
import { DeviceDetailScreen } from './screens/settings/DeviceDetailScreen';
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
import { ModelsSettingsScreen, ProviderPicker } from './screens/settings/ModelsSettingsScreen';
import {
  ConnectionFormScreen,
  type ConnectionTarget,
} from './screens/settings/ConnectionFormScreen';
import { ConnectionModelScreen } from './screens/settings/ConnectionModelScreen';
import { WebSearchSettingsScreen } from './screens/settings/WebSearchSettingsScreen';
import { NetworkSettingsScreen } from './screens/settings/NetworkSettingsScreen';
import { SettingsRootScreen } from './screens/settings/SettingsRootScreen';
import type { ConnectionCatalog } from './state/settings/models';
import { seedSideDraft, sendDraft, type ParsedDiffFile } from './state/chat';
import type { SideDraftRequest } from './state/sideQuestions';
import {
  activeHostInfo,
  closeAddComputerFlow,
  currentDeepLink,
  showToast,
  clearDeepLink,
  currentPendingTicket,
  currentToastMessage,
  dismissToast,
  hasPairedHosts,
  joinedServer,
  hostBootstrapError,
  isBootstrapped,
  isPairingBusy,
  isPairingModalOpen,
  startHostPool,
  hostById,
  hostConnectionState,
  savedHosts,
  type SessionLink,
} from './state/hostPool';
import { startInboxStore, totalPendingCount, type InboxItem } from './state/inbox';
import { hapticSelection } from './state/preferences';
import {
  catalogHeadDeferred,
  findScopedSession,
  runningChats,
  startSessionsStore,
  type ScopedSession,
} from './state/sessions';
import { motion, spacing, type } from './theme/tokens';
import { BannerNotice, ScreenHeader } from './ui';

type OnboardingRoute =
  | { name: 'welcome' }
  | { name: 'scan'; purpose: 'pair' | 'server' }
  | { name: 'confirm' }
  | { name: 'server'; invitation?: ServerInvite };
type MirrorDetail = { name: 'mirrorDetail'; ref: SessionRef };
type ChatsRoute =
  | { name: 'list' }
  | { name: 'server'; invitation: ServerInvite }
  | { name: 'mirror'; rootId?: string }
  | MirrorDetail
  | { name: 'chat'; item: ScopedSession; main?: ScopedSession }
  | { name: 'sideDraft'; request: SideDraftRequest }
  | { name: 'files'; item: ScopedSession }
  | { name: 'diff'; item: ScopedSession; file: ParsedDiffFile };
type InboxRoute = { name: 'list' } | { name: 'review'; item: InboxItem };
type SettingsRoute =
  | { name: 'serverSettings' }
  | { name: 'server'; invitation?: ServerInvite }
  | { name: 'scan'; purpose: 'server' }
  | { name: 'role'; rootId: string; target: RoleTarget }
  | { name: 'plugin'; rootId: string; instance: string[] }
  | { name: 'mcpServer'; rootId: string; target: McpTarget }
  | { name: 'skill'; rootId: string; target: SkillTarget }
  | { name: 'root' }
  | ({ name: 'notes' } & NotesTarget)
  | { name: 'device'; rootId: string }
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
    if (link?.target === 'session' && !props.isModal) {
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
      const routes = nav.routes();
      if (routes[routes.length - 1]?.name !== 'scan') {
        nav.push({ name: 'scan', purpose: 'pair' });
      }
    }
  });

  return (
    <View style={{ flex: 1, backgroundColor: token('canvas') }}>
      <NavStack state={nav} style={{ flex: 1 }}>
        {(route) => {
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
              onStartScan={() => nav.push({ name: 'scan', purpose: 'pair' })}
              onServer={() => nav.push({ name: 'server' })}
              onCloseModal={props.isModal ? closeAddComputerFlow : undefined}
            />
          );
        }}
      </NavStack>
      <AdvancedConnectSheet onTicketReady={pushConfirm} ready={props.sheetReady} />
    </View>
  );
}

function MainTabShell() {
  const activeTab = signal(0);
  const chatSelection = signal<Selection | null>(null);
  const selectingChats = () => activeTab() === 0 && chatSelection() !== null;
  let tabEpoch = 0;
  const selectTab = (index: number) => {
    if (index === untracked(activeTab)) return;
    tabEpoch++;
    activeTab.set(index);
  };
  const chatsNav = createNavStack<ChatsRoute>([{ name: 'list' }]);
  const inboxNav = createNavStack<InboxRoute>([{ name: 'list' }]);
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
    const routes = untracked(() => chatsNav.routes());
    const remaining = routes.filter(
      (route) => route.name !== 'mirror' && route.name !== 'mirrorDetail',
    );
    if (remaining.length !== routes.length) chatsNav.setRoutes(remaining);
  });

  const insets = safeAreaInsets();
  const tabHeight = signal(0);
  const accessoryHeight = signal<number>(spacing.rowMinHeight);
  const atRoot = () =>
    (activeTab() === 0 && chatsNav.routes().length === 1) ||
    (activeTab() === 1 && inboxNav.routes().length === 1) ||
    (activeTab() === 2 && settingsNav.routes().length === 1);
  const showAccessory = () =>
    atRoot() &&
    !selectingChats() &&
    !keyboardFrame().height &&
    !isPairingModalOpen() &&
    tabHeight() > 0;

  const accessoryVisible = () => isAvailable && showAccessory() && runningChats().length > 0;
  const rootBottomPadding = () => {
    const clearance = insets().bottom + spacing.tabBarClearance;
    return accessoryVisible()
      ? Math.max(clearance, tabHeight() + accessoryHeight() + 8)
      : clearance;
  };

  const tabItems = (): TabBarItem[] => {
    const pending = totalPendingCount();
    return [
      {
        title: tr('Chats'),
        icon: 'bubble.left.and.bubble.right',
        selectedIcon: 'bubble.left.and.bubble.right.fill',
      },
      {
        title: tr('Pending'),
        icon: pending > 0 ? 'tray.full' : 'tray',
        selectedIcon: pending > 0 ? 'tray.full.fill' : 'tray.fill',
        badge: pending > 0 ? formatCount(pending) : undefined,
      },
      {
        title: tr('Settings'),
        icon: 'gearshape',
        selectedIcon: 'gearshape.fill',
      },
    ];
  };

  const handleTabChange = (index: number) => {
    if (currentDeepLink()?.target === 'session') clearDeepLink();
    if (index === activeTab()) {
      if (index === 0) chatsNav.popToRoot();
      else if (index === 1) inboxNav.popToRoot();
      else if (index === 2) settingsNav.popToRoot();
      return;
    }
    selectTab(index);
    hapticSelection();
  };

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
      fromAccessory,
      stillSelected,
      replaceMirror,
      link,
    }: {
      pending?: InboxRoute;
      fromAccessory?: boolean;
      stillSelected?: () => boolean;
      replaceMirror?: MirrorDetail;
      link?: SessionLink;
    } = {},
  ) => {
    const request = ++openRequest;
    const routes = chatsNav.routes();
    const inboxRoutes = pending ? inboxNav.routes() : undefined;
    const tab = tabEpoch;
    const generation = activeHostInfo(rootId)?.generation;
    const current = () =>
      request === openRequest &&
      (!stillSelected || stillSelected()) &&
      tab === tabEpoch &&
      chatsNav.routes() === routes &&
      (!inboxRoutes ||
        (activeTab() === 1 &&
          inboxRoutes.at(-1) === pending &&
          inboxNav.routes() === inboxRoutes)) &&
      activeHostInfo(rootId)?.generation === generation;
    if (!current()) return;
    void (async () => {
      const item =
        known && (generation == null || !catalogHeadDeferred(rootId))
          ? known
          : await observeSession(rootId, sessionId, hostName);
      if (!current()) return;
      let main: ScopedSession | undefined;
      const branch = item.session.branch;
      if (branch?.side) {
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
      chatsNav.setRoutes([
        ...(pending || fromAccessory || (link && !link.inChat)
          ? routes.slice(0, 1)
          : replaceMirror
            ? routes.slice(0, -1)
            : routes),
        ...(main && !replaceMirror ? [{ name: 'chat', item: main } as const] : []),
        { name: 'chat', item, main },
      ]);
      selectTab(0);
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
    const paired = hosts.filter((host) => !host.mirrored && !host.ephemeral);
    const fail = () => {
      if (currentDeepLink() !== link) return;
      clearDeepLink();
      showToast(tr('Could not open the conversation.'));
    };
    if (!paired.length || isPairingModalOpen()) return fail();
    const tab = tabEpoch;
    const chats = chatsNav.routes();
    const inbox = inboxNav.routes();
    const settings = settingsNav.routes();
    let disposed = false;
    const unchanged = () =>
      !disposed &&
      !isPairingModalOpen() &&
      tabEpoch === tab &&
      chatsNav.routes() === chats &&
      inboxNav.routes() === inbox &&
      settingsNav.routes() === settings;
    const implicit = !link.rootId && hosts.length === 1;
    const selected = signal(implicit ? paired[0]!.rootId : link.rootId);
    if (!selected()) {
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
      }).then(({ action }) => {
        if (currentDeepLink() !== link) return;
        if (action && action !== 'cancel') selected.set(action);
        else clearDeepLink();
      }, fail);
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
        host.mirrored ||
        host.ephemeral ||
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
        (state.status === 'offline' && state.autoReconnect !== false)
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

  effect(() => {
    const link = currentDeepLink();
    if (!link || link.target === 'scan') return;
    if (link.target === 'session') return untracked(() => followSessionLink(link));
    closeCodeBlock();
    clearDeepLink();
    if (link.target === 'server') {
      untracked(() => {
        if (isPairingModalOpen()) closeAddComputerFlow();
        const confirmation = { name: 'server', invitation: link.invitation } as const;
        if (chatsNav.routes().at(-1)?.name === 'server') chatsNav.replace(confirmation);
        else chatsNav.push(confirmation);
        selectTab(0);
      });
    } else if (link.target === 'chats') selectTab(0);
    else if (link.target === 'pending') selectTab(1);
    else if (link.target === 'settings') selectTab(2);
  });

  const openMirrorSession = (ref: SessionRef, replace?: MirrorDetail) => {
    if (activeHostInfo(ref.rootId)) {
      openConversation(
        ref.rootId,
        ref.sessionId,
        hostById(ref.rootId)?.hostName ?? ref.rootId,
        undefined,
        {
          stillSelected: replace && (() => chatsNav.routes().at(-1) === replace),
          replaceMirror: replace,
        },
      );
    } else if (!replace) {
      chatsNav.push({ name: 'mirrorDetail', ref });
    }
  };

  const wireSide = (main: ScopedSession, session: AgentSession): ChatsRoute => ({
    name: 'chat',
    item: scoped(main.rootId, main.hostName, session),
    main,
  });

  return (
    <View style={{ flex: 1, backgroundColor: token('grouped-bg') }}>
      {/* Tab 1: Chats */}
      <View
        style={{
          position: 'absolute',
          left: 0,
          top: 0,
          right: 0,
          bottom: 0,
          display: activeTab() === 0 ? 'flex' : 'none',
        }}
      >
        <NavStack state={chatsNav} style={{ flex: 1 }}>
          {(route) => {
            if (route.name === 'server') {
              return (
                <ServerEnrollmentScreen
                  invitation={route.invitation}
                  backLabel={tr('Chats')}
                  close={() => chatsNav.remove(route)}
                />
              );
            }
            if (route.name === 'sideDraft') {
              const { request } = route;
              return (
                <ChatScreen
                  item={request.main}
                  active={() => chatsNav.routes().at(-1) === route}
                  onBack={() => chatsNav.pop()}
                  pendingSide={{
                    request,
                    onConnectionChanged: () => chatsNav.remove(route),
                    onForked: (session, question, quotes, observed) => {
                      const { rootId } = request.main;
                      seedSideDraft(rootId, session.id, question, quotes);
                      if (activeHostInfo(rootId)?.generation !== request.generation) return;
                      // Only the accepted fork receipt submits the first question, never route mount.
                      const side = wireSide(
                        { ...request.main, session: observed.session },
                        session,
                      );
                      if (chatsNav.routes().at(-1) === route) chatsNav.replace(side);
                      void sendDraft(
                        rootId,
                        session.id,
                        observed.session.backend ?? observed.rememberedBackend ?? null,
                        () =>
                          activeTab() === 0 &&
                          chatsNav.routes().at(-1) === side &&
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
                  active={() => activeTab() === 0 && chatsNav.routes().at(-1) === route}
                  back={() => chatsNav.pop()}
                  open={openMirrorSession}
                  live={(ref) => {
                    if (route.name === 'mirrorDetail') openMirrorSession(ref, route);
                  }}
                />
              );
            }
            if (route.name === 'chat') {
              const ref = {
                rootId: route.item.rootId,
                sessionId: route.item.session.id,
                kind: route.item.session.kind,
              };
              return (
                <If
                  when={!activeHostInfo(ref.rootId) && hostById(ref.rootId)?.mirrored}
                  else={
                    <ChatScreen
                      item={route.item}
                      backToChat={chatsNav.routes().indexOf(route) > 1}
                      mainChat={route.main}
                      onBack={() => chatsNav.pop()}
                      active={() => activeTab() === 0 && chatsNav.routes().at(-1) === route}
                      onAskSideQuestion={(request) => chatsNav.push({ name: 'sideDraft', request })}
                      onFamily={(target) => {
                        const { rootId, hostName } = route.item;
                        if (target.kind === 'parent')
                          openConversation(
                            rootId,
                            target.id,
                            hostName,
                            findScopedSession(rootId, target.id),
                          );
                        else
                          chatsNav.push({
                            name: 'chat',
                            item: scoped(rootId, hostName, target.session),
                          });
                      }}
                      onOpenSideQuestion={(main, session) => chatsNav.push(wireSide(main, session))}
                      onOpenProjectFiles={(item) => chatsNav.push({ name: 'files', item })}
                    />
                  }
                >
                  <NavPage
                    style={{ flex: 1 }}
                    title={route.item.session.title}
                    hidesBottomBarWhenPushed
                    headerShadowVisible={false}
                    header={
                      <ScreenHeader
                        title={route.item.session.title}
                        backLabel={chatsNav.routes().indexOf(route) > 1 ? tr('Back') : tr('Chats')}
                        onBack={() => chatsNav.pop()}
                      />
                    }
                  >
                    <ServerMirror
                      rootId={ref.rootId}
                      session={() => ref}
                      open={openMirrorSession}
                    />
                  </NavPage>
                </If>
              );
            }
            if (route.name === 'files') {
              return (
                <ProjectFilesScreen
                  item={route.item}
                  onBack={() => chatsNav.pop()}
                  onOpenDiff={(file) => chatsNav.push({ name: 'diff', item: route.item, file })}
                  onQuotedBackToChat={() => chatsNav.pop()}
                />
              );
            }
            if (route.name === 'diff') {
              return (
                <DiffScreen
                  rootId={route.item.rootId}
                  sessionId={route.item.session.id}
                  canQuote={route.item.session.kind !== 'room'}
                  file={route.file}
                  onBack={() => chatsNav.pop()}
                  onQuotedBackToChat={() => chatsNav.pop(2)}
                />
              );
            }
            return (
              <ChatListScreen
                active={() => activeTab() === 0 && chatsNav.routes().at(-1) === route}
                bottomPadding={rootBottomPadding()}
                selectedChats={chatSelection}
                onOpenMirror={(rootId) => chatsNav.push({ name: 'mirror', rootId })}
                onOpenSession={(item, stillSelected) =>
                  openConversation(item.rootId, item.session.id, item.hostName, item, {
                    stillSelected,
                  })
                }
              />
            );
          }}
        </NavStack>
      </View>

      {/* Tab 2: Pending Inbox */}
      <View
        style={{
          position: 'absolute',
          left: 0,
          top: 0,
          right: 0,
          bottom: 0,
          display: activeTab() === 1 ? 'flex' : 'none',
        }}
      >
        <NavStack state={inboxNav} style={{ flex: 1 }}>
          {(route) => {
            if (route.name === 'review') {
              return (
                <ReviewDetailScreen
                  active={() => activeTab() === 1 && inboxNav.routes().at(-1) === route}
                  item={route.item}
                  onBack={() => inboxNav.remove(route)}
                  onOpenConversation={(rootId, sessionId, hostName) =>
                    openConversation(
                      rootId,
                      sessionId,
                      hostName,
                      findScopedSession(rootId, sessionId),
                      { pending: route },
                    )
                  }
                />
              );
            }
            return (
              <InboxScreen
                active={() => activeTab() === 1 && inboxNav.routes().at(-1) === route}
                bottomPadding={rootBottomPadding()}
                onOpenItem={(item) => inboxNav.push({ name: 'review', item })}
              />
            );
          }}
        </NavStack>
      </View>

      {/* Tab 3: Settings */}
      <View
        style={{
          position: 'absolute',
          left: 0,
          top: 0,
          right: 0,
          bottom: 0,
          display: activeTab() === 2 ? 'flex' : 'none',
        }}
      >
        <NavStack state={settingsNav} style={{ flex: 1 }}>
          {(route) => {
            if (route.name === 'scan')
              return (
                <ScanScreen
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

            if (route.name === 'notes')
              return (
                <NotesScreen
                  target={route}
                  onOpen={(noteId) => settingsNav.push({ ...route, noteId })}
                  onBack={() => settingsNav.pop()}
                />
              );
            if (route.name === 'computer') {
              return (
                <ComputerSettingsScreen
                  rootId={route.rootId}
                  onOpenNotes={openNotes}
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
            if (route.name === 'device') {
              return (
                <DeviceDetailScreen
                  rootId={route.rootId}
                  onOpenNotes={openNotes}
                  onBack={() => settingsNav.remove(route)}
                />
              );
            }
            const active = () =>
              !isPairingModalOpen() && activeTab() === 2 && settingsNav.routes().at(-1) === route;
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
            if (route.name === 'role')
              return (
                <RoleEditor
                  rootId={route.rootId}
                  active={active}
                  onBack={back}
                  target={route.target}
                />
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
                case 'roles':
                  return (
                    <RolesSettingsScreen
                      rootId={route.rootId}
                      active={active}
                      onBack={back}
                      backLabel={backLabel}
                      open={(target) =>
                        settingsNav.push({ name: 'role', rootId: route.rootId, target })
                      }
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
                      open={(target) =>
                        settingsNav.push({ name: 'skill', rootId: route.rootId, target })
                      }
                    />
                  );
                case 'general':
                  return (
                    <GeneralSettingsScreen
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
                onOpenServer={() =>
                  settingsNav.push(joinedServer() ? { name: 'serverSettings' } : { name: 'server' })
                }
                onOpenComputer={(rootId) => settingsNav.push({ name: 'computer', rootId })}
                onOpenDevice={(rootId) => settingsNav.push({ name: 'device', rootId })}
                onOpenHostSetting={(domain, rootId) =>
                  settingsNav.push({ name: 'hostSetting', domain, rootId })
                }
              />
            );
          }}
        </NavStack>
      </View>

      <If when={accessoryVisible()}>
        <RunningChats
          bottom={tabHeight()}
          onHeight={accessoryHeight.set}
          onOpen={(item) => {
            if (currentDeepLink()?.target === 'session') clearDeepLink();
            openConversation(item.rootId, item.session.id, item.hostName, item, {
              fromAccessory: true,
              stillSelected: showAccessory,
            });
          }}
        />
      </If>

      {/* Keep the bar mounted so UIKit can combine navigation and selection visibility. */}
      {isAvailable ? (
        <TabBar
          testID="main-tab-bar"
          hidden={selectingChats()}
          onLayout={({ bounds }) => tabHeight.set(bounds.size.height)}
          items={tabItems()}
          selectedIndex={activeTab()}
          onChange={({ index }) => handleTabChange(index)}
          style={{
            position: 'absolute',
            left: 0,
            right: 0,
            bottom: 0,
          }}
        />
      ) : (
        <If when={atRoot() && !selectingChats()}>
          <View
            testID="main-tab-bar"
            style={{
              position: 'absolute',
              left: 0,
              right: 0,
              bottom: 0,
              height: 54,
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
                <View
                  role="button"
                  accessibilityLabel={item().title}
                  onPress={() => handleTabChange(index())}
                  style={{
                    flex: 1,
                    minHeight: 44,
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
                      color: activeTab() === index() ? token('primary') : token('muted-foreground'),
                    }}
                  >
                    {item().title}
                  </Text>
                  <If when={item().badge}>
                    <Text
                      style={{
                        ...type.caption,
                        fontWeight: '700',
                        color: token('primary'),
                      }}
                    >
                      {item().badge}
                    </Text>
                  </If>
                </View>
              )}
            </Each>
          </View>
        </If>
      )}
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
    if (ref && props.active() && activeHostInfo(ref.rootId)) untracked(() => props.live(ref));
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
  startHostPool();
  startSessionsStore();
  startInboxStore();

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
        pointerEvents: 'box-none',
      }}
    >
      <ToastStack placement="topCenter" style={{ width: 320 }}>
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
          </Toast>
        </If>
      </ToastStack>
    </Overlay>
  );
}
