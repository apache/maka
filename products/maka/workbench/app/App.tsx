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
  batch,
  cleanup,
  computed,
  createAnimatedValue,
  Easing,
  effect,
  host as nativeShell,
  keymap,
  lifecycle,
  platform,
  reduceMotion,
  signal,
  Storage,
  type ViewRef,
  Text,
  untracked,
  View,
  type JSX,
  type Signal,
} from 'nsh';
import { Tabs } from 'nsh/base';
import { host as nativeHost } from 'maka/host';
import type {
  AgentWorkspaceSelection,
  AgentSessionKind,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import { SideAskCard, SideCardFrame } from './SideQuestionCard';
import type {
  UiModule,
  UiRootProps,
  UiRuntime,
} from '../../../../packages/plugin-sdk/src/workbench.js';
import type {
  ModelSelection,
  UiTarget,
} from '../../../../packages/plugin-sdk/src/generated/runtime.js';
import {
  conversationNavigationView,
  conversationSessionView,
  conversationPreviewView,
  roomWorkspaceView,
  type RoomWorkspaceHandle,
  type RoomDirectory,
  settingsViewContract,
  type ConversationCompact,
  type SideQuestionRequest,
  quickToolsSettings,
  type SettingsPageInput,
  type SettingsViewHandle,
  type ConversationShell,
  type ConversationSessionHandle,
  type ConversationPreviewHandle,
} from '../../../../packages/plugin-sdk/src/workbench-views.js';
import { Application, currentWindow, isAvailable as desktopAvailable } from 'nsh/desktop';
import { QuickLauncher } from './QuickLauncher';
import { revealFromLauncher } from './systemPermissionsCore';
import { startDesktopQuickToolsSync } from './quickToolsSettingsSync';
import { createLegacyQuickNotesMigrator } from './quick-notes-migration';
import { settingsValue } from './settingsOperations';
import { appUpdater } from './appUpdater';
import {
  createHostQuickToolsDeployment,
  createQuickTools,
  quickPluginName,
  quickSettingsItems,
  QuickToolsSettings,
  type QuickTools,
} from './QuickTools';
import { initializeInputSourcePreferences, inputSourcePreferences } from './inputSourcePreferences';
import { registerTrayActions, type TrayLauncherToggleOptions } from './trayMenuPreferences';
import {
  controlsLeft,
  headerInsets,
  createTopChromeSidebar,
  inlineTitleBar,
  ownTitleBar,
  panelTopInset,
  routeRootCreation,
  sidebarIconSize,
  sidebarRowHeight,
  TITLE_BAR_HEIGHT,
  topChromeBar,
  sidebarShortcut,
  windowDrag,
  windowTitle,
} from './chrome';
import { CONTROL_RADIUS, planExistingSideReveal } from './sideCardLayout';
import {
  createPreviewDialog,
  createSidebarHover,
  DEFAULT_SIDEBAR_WIDTH,
  Workbench,
  WorkbenchTitleBar,
  workbenchLayout,
  canDockPreview,
  isCompactViewport,
  sidePaneVisible,
} from './Workbench';
import { createPaneSessionCoordinator } from './sessionLifecycle';
import { Toaster } from './Feedback';
import { HoldDictationOverlay } from './holdDictation';
import { UpdateCountdownBanner } from './UpdateCountdownBanner';
import { WhatsNewOverlay } from './WhatsNew';
import {
  ConversationSkeleton,
  LoadingReveal,
  SettingsSkeleton,
  SidebarListSkeleton,
} from './Loading';
import { Icon } from './Icon';
import { currentLocale, isRtlLayout, setLocaleAuthorityRoot, tr, type MessageKey } from './locale';
import { toast } from './toastStore';
import {
  Button,
  bodyTextStyle,
  C,
  controlHoverStyle,
  controlStyle,
  controlWellRadius,
  ink,
  lineWidth,
  motion,
  PILL,
  quietActiveStyle,
  quietFocusStyle,
  radius,
  segmentedThumbStyle,
  sidebarLabelStyle,
  SidebarToggle,
  fontSizes,
  menuDetailTextStyle,
  fontWeights,
  isTouchIdiom,
  ViewSegment,
  ViewSegmentGroup,
} from './ui';
import { createHost, HostProvider, uiHost, type Output } from './host';
import { resolveScopedCreateBackend } from './modelSelection';
import { promptTemplates } from './promptTemplates';
import { registerDesktopLeaseSystemPermissionsOpener } from './desktopLeaseHost';
import { sidebarPreferences } from './sidebarPreferences';
import { DialogClose, DialogHeader, ModalDialog, hasOpenModalSurface } from './ModalDialog';
import { createPlugins } from './plugins/registry';
import { RecallSearch, type RecallAnchor } from './RecallSearch';
import { PluginInstances, registerPluginErrorRecovery } from './plugins/RuntimeView';
import { MirrorBrowser } from './MirrorBrowser';
import { ConnectComputer, RootEmptyState, WslActivationPanel } from './ComputerModals';
import {
  ComputerSwitcher,
  SettingsComputerSwitcher,
  type WorkspaceBrowserFleet,
} from './ComputerFilterPopover';
import { WorkspaceBrowser } from './WorkspaceBrowser';
import { WorkspacePicker, type WorkspacePickerTarget } from './WorkspacePicker';
import {
  hasStashedPendingDraft,
  openPendingDraftStashScope,
  prunePendingDrafts,
} from '../../../../plugins/agent/conversations/ui/draftPermissions';
import { createRootCatalog } from './rootCatalog';
import {
  resolveMultiComputerTargetRoot,
  resolveNewConversationRoute,
  resolveSidebarSearch,
  selectBakaOnRoot,
  type FleetMarkReadTarget,
} from './sidebarMultiComputer';
import {
  activateWsl,
  connectRoot,
  connectSsh,
  initialWslDistro,
  listRoots,
  listWslEnvironments,
  mutateRoot,
  notifyNetworkChange,
  pendingRootWrites,
  refreshDirectory,
  refreshWslEnvironments,
  rootClient,
  rootRecentModel,
  scopeRoot,
  supportsSsh,
} from './rootClient';
import { createRootWrites, rootWrite } from './rootWrites';
import {
  creationTarget,
  sessionKey,
  type ProjectCheckout,
  type RootInfo,
  type ScopedSessionRef,
  type WslEnvironmentInfo,
} from './scopedRoots';
import { ensurePredictionPreferences } from './messagePrediction';
import { RoomJoin } from './RoomJoin';
import { openRoomJoin, roomInviteNavigation } from './roomInviteNavigation';
import { subscribeRoomInviteLinks } from './roomInviteLinks';
import { watchNotificationPress } from './notifications';
import { errorText, renderText, UiError } from './text';
import { collectUnread, runWithConcurrency } from './unread';

type Configuration = {
  navigation: UiTarget;
  session: UiTarget;
  preview: UiTarget;
  settings: UiTarget;
  rooms: UiTarget;
};
type SavedRoot = {
  selection: Selection;
  computerFilter?: string | null;
  activeWslDistro?: string | null;
  targetRootId?: string;
  sideSessionIds?: string[];
  terminalSidebar?: boolean;
  sidebarWidth?: number;
  settings: { model?: ModelSelection; page?: string; rootId?: string | null } | null;
};

type Selection = { rootId: string; sessionId: string | null; kind: AgentSessionKind };

type SidePane = {
  id(): string;
  handle: Signal<ConversationSessionHandle | null>;
  render(): JSX.Element;
};

function App(
  props: UiRootProps<JSX.Element> & {
    saveWith(prepare: () => Promise<SavedRoot>): () => void;
    quick: QuickTools;
  },
) {
  appUpdater.init();
  const { context, runtime } = props;
  const configuration = context.configuration as unknown as Configuration;
  const saved = context.restored as SavedRoot | null;
  const localRootId = nativeHost.rootId;
  const selection = signal<Selection>(
    saved?.selection ?? {
      rootId: localRootId,
      sessionId: nativeHost.initialSession,
      kind: 'agent',
    },
  );
  const selected = computed(() => (selection().kind === 'agent' ? selection().sessionId : null));
  const rootId = computed(() => selection().rootId);
  const isLocal = () => platform.os !== 'web' && rootId() === localRootId;
  const activeWslDistro = signal<string | null>(saved?.activeWslDistro ?? null);
  const wslEnvs = signal<WslEnvironmentInfo[]>([]);
  const activatingWsl = signal<{ distro: string; overrideRoot?: string } | null>(null);
  const wslError = signal<string | null>(null);
  const computerFilter = signal<string | null>(saved?.computerFilter ?? null);
  const serverSearch = signal(false);
  const roots = signal<RootInfo[]>([]);
  const appHost = createHost(uiHost);
  const ensureLegacyNotesMigrated = createLegacyQuickNotesMigrator(
    Storage,
    async (input) => {
      settingsValue((await appHost.mutation('notes', 'create', input)).reply);
    },
    () => (platform.os === 'web' ? false : appHost.hasService('notes')),
  );
  if (platform.os !== 'web') {
    effect(() => {
      // Re-attempt legacy quick-notes migration when core Notes becomes available after startup.
      const hasNotesStage = runtime
        .stages()
        .some((item) => item.instance.package?.id === 'maka.notes');
      if (hasNotesStage) void ensureLegacyNotesMigrated();
    });
  }
  const localRoot = () => roots().find(({ kind }) => kind === 'local');
  const currentRoot = () => roots().find((root) => root.rootId === rootId());
  const scopedSelection = (): ScopedSessionRef | null => {
    const current = selection();
    return current.sessionId === null ? null : { ...current, sessionId: current.sessionId };
  };
  const scopedUi = signal<{
    rootId: string;
    admission: string;
    runtime: typeof runtime;
  } | null>(null);
  const mountedRemote = signal<{ rootId: string; admission: string } | null>(null);
  effect(() => {
    if (isLocal()) {
      if (untracked(mountedRemote) !== null) mountedRemote.set(null);
      return;
    }
    const cur = currentRoot();
    if (cur?.connected) {
      const admission = cur.admission ?? cur.rootId;
      const prev = untracked(mountedRemote);
      if (!prev || prev.rootId !== cur.rootId || prev.admission !== admission) {
        mountedRemote.set({ rootId: cur.rootId, admission });
      }
      return;
    }
    if (cur?.state === 'reconnecting') {
      const prev = untracked(mountedRemote);
      if (prev && prev.rootId === cur.rootId) {
        return;
      }
    }
    if (untracked(mountedRemote) !== null) mountedRemote.set(null);
  });
  const currentReconnectingLive = () => {
    const cur = currentRoot();
    return (
      !isLocal() &&
      !cur?.connected &&
      cur?.state === 'reconnecting' &&
      mountedRemote()?.rootId === cur.rootId
    );
  };
  const viewRuntime = () =>
    isLocal() ? runtime : scopedUi()?.rootId === rootId() ? scopedUi()!.runtime : null;
  // Keyed on the mounted runtime's own root + admission so switching between two ready runtimes
  // (e.g. WSL back to local) always remounts NSH views without tearing against mountedRemote().
  const activeViewOwner = computed<{
    key: string;
    rootId: string;
    runtime: typeof runtime;
  } | null>(() => {
    if (isLocal()) {
      return runtime.ready() ? { key: 'local', rootId: localRootId, runtime } : null;
    }
    const scoped = scopedUi();
    if (!scoped || scoped.rootId !== rootId() || !scoped.runtime.ready()) return null;
    return {
      key: `${scoped.rootId}:${scoped.admission}`,
      rootId: scoped.rootId,
      runtime: scoped.runtime,
    };
  });
  const attachScopedUi = (id: string, admission: string, active: typeof runtime) => {
    const scoped = { rootId: id, admission, runtime: active };
    scopedUi.set(scoped);
    return () => {
      if (scopedUi() === scoped) scopedUi.set(null);
    };
  };
  const targetRootId = signal(saved?.targetRootId);
  const target = () => creationTarget(roots(), targetRootId());
  const checkout = signal<ProjectCheckout | null>(null);
  const chooseTarget = (rootId: string, nextCheckout?: ProjectCheckout) => {
    batch(() => {
      targetRootId.set(rootId);
      checkout.set(nextCheckout ?? null);
    });
  };
  const connection = signal(false);
  const showConnect = () => connection.set(true);
  const picker = signal<{
    root: RootInfo;
    targets?: readonly WorkspacePickerTarget[];
    instance: number;
  } | null>(null);
  const creating = signal(false);
  const writesChanged = signal(0);
  const onWritesChanged = () => writesChanged.update((version) => version + 1);
  const creates = createRootWrites('create', mutateRoot, onWritesChanged);
  const bakaOpens = createRootWrites('openBaka', mutateRoot, onWritesChanged);
  const writeLoads = signal(new Map<string, symbol | true>());
  const canWrite = (root: RootInfo) =>
    root.kind === 'local' || root.kind === 'wsl' || writeLoads().get(root.rootId) === true;
  const retryCreation = () => {
    writesChanged();
    const root = target();
    return root !== undefined && creates.get(root.rootId, 'create') !== undefined;
  };
  const terminal = platform.idiom === 'terminal';
  const terminalSidebar = signal(
    isCompactViewport()
      ? selection().kind === 'agent' && selected() === null
      : (saved?.terminalSidebar ?? true),
  );
  const menuOpen = signal(false);
  const sidebarWidth = signal(saved?.sidebarWidth ?? (terminal ? 256 : DEFAULT_SIDEBAR_WIDTH));
  const sidebarExpanded = () =>
    terminal
      ? terminalSidebar()
      : isCompactViewport()
        ? menuOpen()
        : sidebarPreferences.layout.expanded();
  const setSidebarExpanded = (open: boolean) => {
    if (terminal) terminalSidebar.set(open);
    else if (isCompactViewport()) menuOpen.set(open);
    else
      void sidebarPreferences.layout
        .set(open)
        .catch((reason) => console.error('Saving sidebar preference', reason));
  };
  let sidebarButton: ViewRef | undefined;
  effect(() => {
    if (!isCompactViewport() && untracked(menuOpen)) menuOpen.set(false);
  });
  if (platform.os === 'web') {
    cleanup(nativeShell.on('sidebarBack', () => menuOpen.set(false)));
    cleanup(() => {
      if (untracked(menuOpen)) void nativeShell.call('sidebarMenu', { open: false });
    });
    effect(() => {
      void nativeShell.call('sidebarMenu', { open: menuOpen() });
    });
  }
  let hadMenu = false;
  effect(() => {
    const open = menuOpen();
    if (hadMenu !== open) sidebarButton?.focus();
    hadMenu = open;
    if (open && !hasOpenModalSurface())
      return keymap.bind('escape', () => menuOpen.set(false), { when: 'always' });
  });
  const workspaceMode = computed(() =>
    selection().kind === 'room' ? ('rooms' as const) : ('conversations' as const),
  );
  const roomWorkspace = signal<RoomWorkspaceHandle | null>(null);
  const pendingRoom = signal<{ id: string; resolve(opened: boolean): void } | null>(null);
  const cancelRoomOpen = () => {
    const pending = pendingRoom();
    pendingRoom.set(null);
    pending?.resolve(false);
  };
  cleanup(cancelRoomOpen);
  effect(() => {
    const rooms = roomWorkspace();
    const pending = pendingRoom();
    if (!rooms || !pending) return;
    pendingRoom.set(null);
    void rooms.open(pending.id).then(pending.resolve, () => pending.resolve(false));
  });
  const pendingStageUri = signal<{
    uri: string;
    targetRuntime: UiRuntime<JSX.Element>;
    resolve(opened: boolean): void;
  } | null>(null);
  let stageOpenGeneration = 0;
  const cancelStageOpen = () => {
    stageOpenGeneration += 1;
    const pending = pendingStageUri();
    pendingStageUri.set(null);
    pending?.resolve(false);
  };
  cleanup(cancelStageOpen);
  const stageTargetState = (
    targetRuntime: UiRuntime<JSX.Element>,
  ): 'loading' | 'ready' | 'unavailable' => {
    if (settingsOpened() || workspaceMode() !== 'conversations' || viewRuntime() !== targetRuntime)
      return 'loading';
    if (
      targetRuntime.viewState?.(configuration.preview, conversationPreviewView) === 'unavailable'
    ) {
      return 'unavailable';
    }
    const currentPreview = preview();
    if (!currentPreview) return 'loading';
    const wsState = currentPreview.workspaceState?.();
    if (wsState) return wsState;
    return targetRuntime.ready() && targetRuntime.hasStageHandler() ? 'ready' : 'loading';
  };
  effect(() => {
    const pending = pendingStageUri();
    if (!pending) return;
    const state = stageTargetState(pending.targetRuntime);
    if (state === 'loading') return;
    pendingStageUri.set(null);
    if (state === 'unavailable') {
      pending.resolve(false);
      return;
    }
    let opened = false;
    try {
      opened = pending.targetRuntime.openStageUri(pending.uri);
      if (opened) mainWindow?.focus();
    } catch (reason) {
      console.warn('Could not open stage URI:', reason);
      opened = false;
    } finally {
      pending.resolve(opened);
    }
  });
  const lastAgent = signal<Selection | null>(selection().kind === 'agent' ? selection() : null);
  const lastRoom = signal<Selection | null>(selection().kind === 'room' ? selection() : null);
  effect(() => {
    const route = selection();
    if (route.kind === 'room') lastRoom.set(route);
  });
  const lastRoomId = (root: string) => {
    const room = lastRoom();
    return room?.rootId === root ? room.sessionId : null;
  };
  const roomsRoot = signal<string | null>(selection().kind === 'room' ? selection().rootId : null);
  effect(() => {
    if (workspaceMode() === 'rooms') roomsRoot.set(rootId());
  });
  const settingsOpened = signal(saved?.settings !== null && saved?.settings !== undefined);
  const settingsMounted = signal(settingsOpened());
  const settingsRootId = signal<string | null>(saved?.settings?.rootId ?? null);
  const settingsActivatingWsl = signal<string | null>(null);
  let settingsWslGen = 0;
  const settingsHandle = signal<SettingsViewHandle | null>(null);
  const settingsScopedUi = signal<{
    rootId: string;
    admission: string;
    runtime: typeof runtime;
  } | null>(null);
  const attachSettingsScopedUi = (id: string, admission: string, active: typeof runtime) => {
    const scoped = { rootId: id, admission, runtime: active };
    settingsScopedUi.set(scoped);
    return () => {
      if (settingsScopedUi() === scoped) settingsScopedUi.set(null);
    };
  };
  const settingsModel = signal<ModelSelection | undefined>(saved?.settings?.model);
  const settingsPage = signal<string | undefined>(saved?.settings?.page);
  const settingsNavigation = signal(0);
  const resetSettingsClosedState = () => {
    settingsWslGen++;
    batch(() => {
      settingsOpened.set(false);
      settingsActivatingWsl.set(null);
      settingsRootId.set(null);
      settingsModel.set(undefined);
      settingsPage.set(undefined);
    });
  };
  const isLocalOnlySettingsPage = (page?: string) => {
    if (platform.os === 'web') return false;
    const pageId = page?.split('#')[0];
    return (
      pageId === 'system-permissions' ||
      pageId === 'tray-menu' ||
      pageId === 'dictation' ||
      pageId === quickToolsSettings
    );
  };
  const activeSettingsRootId = computed<string | null>(() => {
    if (isLocalOnlySettingsPage(settingsPage())) return localRootId;
    const explicit = settingsRootId();
    if (explicit) return explicit;
    const cur = currentRoot();
    if (cur?.connected) return cur.rootId;
    if (platform.os !== 'web') return localRootId;
    return roots().find((r) => r.connected)?.rootId ?? null;
  });
  const activeSettingsRoot = () => {
    const id = activeSettingsRootId();
    return id ? (roots().find((r) => r.rootId === id) ?? null) : null;
  };
  const settingsMountedRemote = computed<{ rootId: string; admission: string } | null>(() => {
    if (!settingsOpened() || settingsActivatingWsl() !== null) return null;
    const id = activeSettingsRootId();
    if (!id || (platform.os !== 'web' && id === localRootId)) return null;
    if (mountedRemote()?.rootId === id) return null;
    const target = roots().find((r) => r.rootId === id);
    if (!target?.connected) return null;
    return { rootId: target.rootId, admission: target.admission ?? target.rootId };
  });
  const settingsOwner = computed<{
    key: string;
    runtime: typeof runtime;
    scope: 'local' | 'current' | 'other';
  } | null>(() => {
    if (settingsActivatingWsl() !== null) return null;
    const id = activeSettingsRootId();
    if (!id) return null;
    if (platform.os !== 'web' && id === localRootId) {
      return runtime.ready() ? { key: 'local', runtime, scope: 'local' } : null;
    }
    if (!settingsOpened()) return null;
    const target = roots().find((r) => r.rootId === id);
    if (!target?.connected) return null;
    const currentScoped = scopedUi();
    if (currentScoped?.rootId === id) {
      return currentScoped.runtime.ready()
        ? {
            key: `${id}:${currentScoped.admission}`,
            runtime: currentScoped.runtime,
            scope: 'current',
          }
        : null;
    }
    const dedicatedScoped = settingsScopedUi();
    if (dedicatedScoped?.rootId === id) {
      return dedicatedScoped.runtime.ready()
        ? {
            key: `${id}:${dedicatedScoped.admission}`,
            runtime: dedicatedScoped.runtime,
            scope: 'other',
          }
        : null;
    }
    return null;
  });
  const settingsPendingRuntime = () => {
    if (settingsActivatingWsl() !== null) return null;
    const id = activeSettingsRootId();
    if (!id) return null;
    if (platform.os !== 'web' && id === localRootId) return runtime;
    if (!activeSettingsRoot()?.connected) return null;
    if (scopedUi()?.rootId === id) return scopedUi()!.runtime;
    if (settingsScopedUi()?.rootId === id) return settingsScopedUi()!.runtime;
    return null;
  };
  const settingsPendingError = () => {
    const err = settingsPendingRuntime()?.updateError() ?? null;
    return err !== null && !appUpdater.isInstalling() ? err : null;
  };
  const session = signal<ConversationSessionHandle | null>(null);
  windowTitle(() =>
    settingsOpened()
      ? tr('Settings')
      : workspaceMode() === 'rooms'
        ? (roomWorkspace()?.title() ?? tr('Rooms'))
        : (session()?.title() ?? null),
  );
  const restoredSides = platform.idiom === 'terminal' ? [] : (saved?.sideSessionIds ?? []);
  const sides = signal<SidePane[]>(restoredSides.map((id) => createSide(id)));
  const besides = () => sides().map((pane) => pane.id());
  const besideSessionIds = () => {
    const card = sideCard()?.pane()?.id();
    return card ? [...besides(), card] : besides();
  };
  const sideFor = (id: string) => sides().find((pane) => pane.id() === id);
  function createSide(
    id: string,
    paneShell = sideShell,
    firstMessage?: string,
    compact?: ConversationCompact,
    firstQuotes?: readonly QuoteRef[],
  ): SidePane {
    // The first message is handed over once: a pane rendered again, as a card
    // is after another mode was shown, must not send it a second time.
    let first =
      firstMessage === undefined ? undefined : { text: firstMessage, quotes: firstQuotes };
    const pane: SidePane = {
      id: signal(id),
      handle: signal<ConversationSessionHandle | null>(null),
      render: () => (
        <If when={activeViewOwner() !== null} else={<ConversationSkeleton />}>
          <Each of={activeViewOwner() ? [activeViewOwner()!] : []} key={(owner) => owner.key}>
            {(owner) => {
              const opening = first;
              first = undefined;
              let attached: ConversationSessionHandle | null = null;
              cleanup(() => {
                if (attached && pane.handle() === attached) pane.handle.set(null);
              });
              return owner().runtime.renderView(
                configuration.session,
                conversationSessionView,
                {
                  shell: paneShell(pane),
                  active: () => workspaceMode() === 'conversations',
                  firstMessage: opening?.text,
                  firstQuotes: opening?.quotes,
                  compact,
                  attach(handle) {
                    attached = handle;
                    if (pane.handle() !== handle) pane.handle.set(handle);
                  },
                },
                { loading: () => <ConversationSkeleton /> },
              );
            }}
          </Each>
        </If>
      ),
    };
    return pane;
  }
  const launcherOpened = signal(false);
  const assistant = signal<SidePane | null>(null);
  const preview = signal<ConversationPreviewHandle | null>(null);
  let alive = true;
  let navigationGeneration = 0;
  cleanup(openPendingDraftStashScope());
  cleanup(() => {
    alive = false;
    navigationGeneration++;
  });
  if (platform.os === 'web') {
    effect(() => {
      setLocaleAuthorityRoot(rootId());
    });
  } else {
    void ensurePredictionPreferences(
      () => appHost.query('settings', 'assistantPreferences', {}),
      localRootId,
    )
      .then((preferences) => {
        if (alive) promptTemplates.observe(preferences, localRootId);
      })
      .catch(() => {});
  }
  const rootsLoaded = signal(false);
  let rootsRead = 0;
  const refreshRoots = async () => {
    const read = ++rootsRead;
    const navigation = navigationGeneration;
    const found = await listRoots();
    if (!alive || rootsRead !== read) return;
    const connected = new Set(found.filter((root) => root.connected).map((root) => root.rootId));
    const loads = writeLoads();
    const live = new Map([...loads].filter(([id]) => connected.has(id)));
    if (live.size !== loads.size) writeLoads.set(live);
    const previous = roots();
    if (JSON.stringify(previous) !== JSON.stringify(found)) roots.set(found);
    if (!rootsLoaded()) rootsLoaded.set(true);
    prunePendingDrafts(new Set([...found.map((root) => root.rootId), localRootId]));
    const filtered = untracked(computerFilter);
    if (filtered !== null && !found.some((root) => root.rootId === filtered)) {
      computerFilter.set(null);
    }
    if (found.length > 0 && !found.some((root) => root.kind === 'local')) {
      const current = untracked(selection);
      if (current.rootId === localRootId) {
        const requested = (
          nativeHost as { preferredRootId?: () => string | null }
        ).preferredRootId?.();
        const preferred =
          (requested ? found.find((root) => root.rootId === requested) : undefined) ??
          found.find((root) => root.connected) ??
          found[0]!;
        setSelection({ rootId: preferred.rootId, sessionId: null, kind: 'agent' });
        chooseTarget(preferred.rootId);
      }
    }
    for (const root of found) {
      if (root.connected) void loadRootWrites(root, navigation);
    }
  };
  const reportRoots = (reason: unknown) =>
    toast.show({
      tone: 'danger',
      message: renderText(errorText(reason, 'Could not load computers.')),
    });
  const routeKey = 'maka.workbench.selectedRoot.' + localRootId;
  const wslEnvKey = 'maka.workbench.activeWslDistro.' + localRootId;
  const persistWslDistro = (distro: string | null) => {
    const write =
      distro === null ? Storage.removeItem(wslEnvKey) : Storage.setItem(wslEnvKey, distro);
    void write.catch(reportRoots);
  };
  const parseWslLaunchArgs = (
    args: readonly string[],
  ): { distro: string; overrideRoot?: string } | null => {
    let distro: string | null = null;
    let overrideRoot: string | undefined;
    for (let i = 0; i < args.length; i++) {
      const arg = args[i];
      if (arg === '--wsl' && i + 1 < args.length && args[i + 1]) {
        distro = args[++i]!;
      } else if (arg?.startsWith('--wsl=') && arg.length > '--wsl='.length) {
        distro = arg.slice('--wsl='.length);
      } else if (arg === '--wsl-root' && i + 1 < args.length && args[i + 1]) {
        overrideRoot = args[++i]!;
      } else if (arg?.startsWith('--wsl-root=') && arg.length > '--wsl-root='.length) {
        overrideRoot = arg.slice('--wsl-root='.length);
      }
    }
    return distro ? { distro, ...(overrideRoot ? { overrideRoot } : {}) } : null;
  };
  let wslActivationGen = 0;
  let wslLeaveCheckGen = 0;
  const leaveRoomWorkspace = async (current: () => boolean): Promise<boolean> => {
    const room = roomWorkspace();
    if (!room) return true;
    if (room.leave) return await room.leave(current);
    await room.flush();
    return true;
  };
  const replaceDistroRoot = (distro: string, confirmed: RootInfo) => {
    roots.update((current) => [
      ...current.filter(
        (item) =>
          item.rootId !== confirmed.rootId && !(item.kind === 'wsl' && item.wslDistro === distro),
      ),
      confirmed,
    ]);
  };
  const supersedePendingOverride = (pending: { distro: string; overrideRoot?: string } | null) => {
    if (
      pending?.overrideRoot &&
      roots().some(
        (root) => root.kind === 'wsl' && root.wslDistro === pending.distro && root.connected,
      )
    ) {
      const targetDistro = pending.distro;
      void activateWsl(targetDistro)
        .then((confirmed) => {
          if (!alive) return;
          replaceDistroRoot(targetDistro, confirmed);
          void refreshRoots().catch(reportRoots);
        })
        .catch(() => {
          if (alive) void refreshRoots().catch(reportRoots);
        });
    }
  };
  const currentOfflineWslDistro = () => {
    const root = currentRoot();
    if (!root || root.kind !== 'wsl' || root.connected || currentReconnectingLive()) return null;
    return root.wslDistro ?? null;
  };
  const selectWslEnvironment = async (
    distro: string,
    options?: { restoreSelection?: Selection; overrideRoot?: string },
  ) => {
    const startGen = wslActivationGen;
    const startNavGen = navigationGeneration;
    const leaveGen = ++wslLeaveCheckGen;
    const current = () =>
      alive &&
      wslLeaveCheckGen === leaveGen &&
      wslActivationGen === startGen &&
      navigationGeneration === startNavGen;
    const buildSelection = (nextRootId: string): Selection =>
      options?.restoreSelection && options.restoreSelection.rootId === nextRootId
        ? options.restoreSelection
        : { rootId: nextRootId, sessionId: null, kind: 'agent' };

    // Verify active panes (including an open Room workspace) can leave BEFORE incrementing
    // wslActivationGen so a vetoed selection never orphans an in-flight activation's cleanup.
    const panes = [
      session(),
      ...sides().map((pane) => pane.handle()),
      sideCard()?.pane()?.handle(),
    ];
    try {
      if (selection().kind === 'room') {
        if (!(await leaveRoomWorkspace(current)) || !current()) return;
      }
      if ((await Promise.all(panes.map((pane) => pane?.leave(current)))).includes(false)) return;
      if (!current() || !(await closeLauncher(undefined, current)) || !current()) return;
    } catch {
      return;
    }
    const existing = !options?.overrideRoot
      ? roots().find((root) => root.kind === 'wsl' && root.wslDistro === distro && root.connected)
      : undefined;
    if (!existing && session()?.hasUnsavedDraft?.()) return;
    const gen = ++wslActivationGen;
    // Capture navigation intent at selection time so if the user navigates elsewhere while WSL
    // is activating, the connection still finishes in the background without hijacking the view.
    const navGen = ++navigationGeneration;

    if (existing) {
      const pending = activatingWsl();
      if (pending && pending.distro !== distro) {
        supersedePendingOverride(pending);
      }
      let confirmed: RootInfo;
      try {
        confirmed = await activateWsl(distro);
      } catch (reason) {
        if (alive) {
          void refreshRoots().catch(reportRoots);
          void listWslEnvironments()
            .then((latest) => {
              if (alive) wslEnvs.set(latest);
            })
            .catch(() => {});
        }
        if (!alive || wslActivationGen !== gen || navigationGeneration !== navGen) return;
        const message = renderText(errorText(reason, 'Could not connect to WSL.'));
        if (session()?.hasUnsavedDraft?.()) {
          toast.show({ tone: 'danger', message });
          return;
        }
        batch(() => {
          activatingWsl.set({ distro });
          wslError.set(message);
        });
        return;
      }
      if (!alive || wslActivationGen !== gen || navigationGeneration !== navGen) {
        if (alive) {
          replaceDistroRoot(distro, confirmed);
          void refreshRoots().catch(reportRoots);
        }
        return;
      }
      replaceDistroRoot(distro, confirmed);
      if (confirmed.rootId !== existing.rootId) {
        void refreshRoots().catch(reportRoots);
      }
      batch(() => {
        activatingWsl.set(null);
        wslError.set(null);
      });
      const switched = await switchSelection(
        buildSelection(confirmed.rootId),
        () => alive && !blocked() && navigationGeneration === navGen,
      );
      if (switched && alive && wslActivationGen === gen && navigationGeneration === navGen) {
        chooseTarget(confirmed.rootId);
      }
      return;
    }

    const previousPending = activatingWsl();
    if (previousPending && previousPending.distro !== distro) {
      supersedePendingOverride(previousPending);
    }

    batch(() => {
      activatingWsl.set({
        distro,
        ...(options?.overrideRoot ? { overrideRoot: options.overrideRoot } : {}),
      });
      wslError.set(null);
    });
    const clearOwnedActivationPanel = () => {
      if (alive && wslActivationGen === gen && activatingWsl() !== null) {
        batch(() => {
          activatingWsl.set(null);
          wslError.set(null);
        });
      }
    };
    try {
      const info = await activateWsl(distro, options?.overrideRoot);
      if (!alive || wslActivationGen !== gen || navigationGeneration !== navGen) {
        if (alive) {
          replaceDistroRoot(distro, info);
          void refreshRoots().catch(reportRoots);
          void listWslEnvironments()
            .then((latest) => {
              if (alive) wslEnvs.set(latest);
            })
            .catch(() => {});
          clearOwnedActivationPanel();
        }
        return;
      }
      const [latestEnvs] = await Promise.all([
        listWslEnvironments().catch(() => wslEnvs()),
        refreshRoots().catch(reportRoots),
      ]);
      if (!alive || wslActivationGen !== gen || navigationGeneration !== navGen) {
        clearOwnedActivationPanel();
        return;
      }
      wslEnvs.set(latestEnvs);
      replaceDistroRoot(distro, info);
      const switched = await switchSelection(
        buildSelection(info.rootId),
        () => alive && !blocked() && navigationGeneration === navGen,
      );
      if (!alive || wslActivationGen !== gen || navigationGeneration !== navGen) {
        clearOwnedActivationPanel();
        return;
      }
      activatingWsl.set(null);
      if (switched) {
        chooseTarget(info.rootId);
      }
    } catch (reason) {
      if (alive) {
        void listWslEnvironments()
          .then((latest) => {
            if (alive) wslEnvs.set(latest);
          })
          .catch(() => {});
      }
      if (!alive || wslActivationGen !== gen) return;
      if (navigationGeneration !== navGen) {
        clearOwnedActivationPanel();
        return;
      }
      wslError.set(renderText(errorText(reason, 'Could not connect to WSL.')));
    }
  };
  const selectWindowsEnvironment = () => {
    wslLeaveCheckGen++;
    wslActivationGen++;
    supersedePendingOverride(activatingWsl());
    batch(() => {
      activatingWsl.set(null);
      wslError.set(null);
    });
    void showLocal();
  };
  effect(() => {
    const pollingActivation = activatingWsl() !== null && wslError() === null;
    const pollingReconnect = currentReconnectingLive() && currentRoot()?.kind === 'wsl';
    const offlineWsl = currentOfflineWslDistro() !== null;
    if (!pollingActivation && !pollingReconnect && !offlineWsl) return;
    const poll = () => {
      void listWslEnvironments()
        .then((latest) => {
          if (alive) wslEnvs.set(latest);
        })
        .catch(() => {});
    };
    poll();
    if (!pollingActivation && !pollingReconnect) return;
    const timer = setInterval(poll, 500);
    cleanup(() => clearInterval(timer));
  });
  if (ownTitleBar) {
    cleanup(startDesktopQuickToolsSync(appHost, props.quick));
  }
  if (desktopAvailable && platform.os !== 'web') {
    cleanup(
      Application.on('secondInstance', ({ args }) => {
        const launch = parseWslLaunchArgs(args);
        if (launch && alive) {
          void refreshWslEnvironments()
            .then((envs) => {
              if (alive) wslEnvs.set(envs);
            })
            .catch(() => {});
          void selectWslEnvironment(launch.distro, { overrideRoot: launch.overrideRoot });
        }
      }),
    );
  }
  if (platform.os !== 'web') {
    const requestedWsl = saved ? null : initialWslDistro();
    void refreshWslEnvironments()
      .then((envs) => {
        if (!alive) return;
        wslEnvs.set(envs);
        if (saved) {
          if (
            saved.activeWslDistro &&
            envs.some((e) => e.distro === saved.activeWslDistro && e.wslVersion !== 1)
          ) {
            void selectWslEnvironment(saved.activeWslDistro, {
              restoreSelection: saved.selection,
            });
          }
          return;
        }
        if (requestedWsl) {
          void selectWslEnvironment(requestedWsl);
          return;
        }
        if (!nativeHost.initialSession) {
          void Storage.getItem(wslEnvKey)
            .then((storedDistro) => {
              if (!alive || !storedDistro || navigationGeneration !== 0) return;
              if (envs.some((e) => e.distro === storedDistro && e.wslVersion !== 1)) {
                void selectWslEnvironment(storedDistro);
              }
            })
            .catch(() => {});
        }
      })
      .catch(() => {});
  }
  if (!saved && !nativeHost.initialSession && !initialWslDistro()) {
    void Storage.getItem(routeKey)
      .then((stored) => {
        if (!stored || !alive || navigationGeneration !== 0 || activeWslDistro() !== null) return;
        const route: unknown = JSON.parse(stored);
        if (
          route &&
          typeof route === 'object' &&
          'rootId' in route &&
          'sessionId' in route &&
          'kind' in route &&
          typeof route.rootId === 'string' &&
          (route.sessionId === null || typeof route.sessionId === 'string') &&
          (route.kind === 'room' || route.kind === 'agent')
        ) {
          selection.set({ rootId: route.rootId, sessionId: route.sessionId, kind: route.kind });
        }
      })
      .catch(reportRoots);
  }
  const persistSelection = (next: Selection) => {
    const nextRoot = roots().find((root) => root.rootId === next.rootId);
    const write =
      next.rootId === localRootId || nextRoot?.kind === 'wsl'
        ? Storage.removeItem(routeKey)
        : Storage.setItem(routeKey, JSON.stringify(next));
    void write.catch(reportRoots);
  };
  const shellSearch = signal<string | null>(null);
  const pendingRecall = signal<RecallAnchor | undefined>(undefined);
  const setSelection = (next: Selection, anchor?: RecallAnchor) => {
    const current = untracked(selection);
    pendingRecall.set(anchor);
    if (
      current.rootId === next.rootId &&
      current.kind === next.kind &&
      current.sessionId === next.sessionId
    )
      return;
    shellSearch.set(null);
    selection.set(next);
    persistSelection(next);
  };
  let directoryRefresh: Promise<void> | undefined;
  const discover = () => {
    // Reflect any local Fleet disconnect/reconnecting transitions immediately without waiting
    // behind network directory/dial I/O.
    void refreshRoots().catch(reportRoots);
    return (directoryRefresh ??= Promise.resolve()
      .then(refreshDirectory)
      .catch(reportRoots)
      .then(refreshRoots)
      .finally(() => {
        directoryRefresh = undefined;
      }));
  };
  const onSelectRoot = (
    nativeHost as {
      onSelectRoot?: (listener: (rootId: string) => void) => () => void;
    }
  ).onSelectRoot;
  if (onSelectRoot) {
    cleanup(
      onSelectRoot((targetRoot) => {
        if (!alive || !targetRoot) return;
        chooseTarget(targetRoot);
        const generation = ++navigationGeneration;
        void switchSelection(
          { rootId: targetRoot, sessionId: null, kind: 'agent' },
          () => alive && !blocked() && navigationGeneration === generation,
        );
      }),
    );
  }
  const checkConnections = () => void discover().catch(reportRoots);
  const hasRemote = () => roots().some((root) => root.kind === 'remote');
  const hasReconnectingRemote = computed(() =>
    roots().some(
      (root) =>
        (root.kind === 'remote' || root.kind === 'wsl') &&
        !root.connected &&
        root.state === 'reconnecting',
    ),
  );
  const directoryPollMs = computed(() =>
    roots().some((root) => root.kind === 'remote' && !root.connected) ? 5_000 : 15_000,
  );
  effect(() => {
    const timer = setInterval(checkConnections, directoryPollMs());
    cleanup(() => clearInterval(timer));
  });
  effect(() => {
    if (!hasReconnectingRemote()) return;
    // Pure in-memory listRoots poll during the 4s grace window so recovery or expiry updates UI promptly.
    const timer = setInterval(() => void refreshRoots().catch(reportRoots), 500);
    cleanup(() => clearInterval(timer));
  });
  effect(() => {
    if (isLocal()) return;
    if (viewRuntime()?.updateError() != null) {
      void refreshRoots().catch(reportRoots);
    }
  });
  const hasMultiComputer = () =>
    roots().length > 1 || wslEnvs().length > 0 || platform.os === 'web';
  const rootCatalog = createRootCatalog(
    () => hasMultiComputer() && workspaceMode() === 'conversations' && !settingsOpened(),
    roots,
    checkConnections,
    {
      excludeCatalogRootId: () => (platform.os === 'web' ? null : localRootId),
    },
  );
  checkConnections();
  const mainWindow = desktopAvailable ? currentWindow() : null;
  if (mainWindow) {
    void initializeInputSourcePreferences().then(() => {
      if (alive && Boolean(mainWindow.state()?.focused)) {
        inputSourcePreferences.onMainWindowFocus();
      }
    });
    let wasActive = lifecycle() === 'active';
    effect(() => {
      const active = lifecycle() === 'active';
      if (!active && wasActive) {
        inputSourcePreferences.onApplicationDeactivate();
      }
      wasActive = active;
    });
    let wasFocused = Boolean(mainWindow.state()?.focused);
    effect(() => {
      const focused = Boolean(mainWindow.state()?.focused);
      if (focused && !wasFocused) {
        inputSourcePreferences.onMainWindowFocus();
        if (hasRemote()) {
          void Promise.resolve()
            .then(notifyNetworkChange)
            .catch(reportRoots)
            .then(refreshRoots)
            .catch(reportRoots);
        } else if (hasMultiComputer()) {
          checkConnections();
        }
      } else if (!focused && wasFocused) {
        inputSourcePreferences.onMainWindowBlur();
      }
      wasFocused = focused;
    });
  }
  const blocked = () => runtime.reloading();
  // A side question's card beside the selected conversation: first where it is
  // asked, then its conversation. One at a time; it stays with that conversation.
  type SideCard = {
    parent: string | null;
    /** Optional vertical page coordinate (px) where the side chat was triggered. */
    anchorTop?: number;
    /** Passages quoted by this card while its first question is still being composed. */
    quotes?: readonly QuoteRef[];
    /** Its conversation, once the question is asked. */
    pane: Signal<SidePane | null>;
    render(): JSX.Element;
  };
  const sideCard = signal<SideCard | null>(null);
  const pendingSideQuotes = (): readonly QuoteRef[] => {
    const card = sideCard();
    return card !== null && card.pane() === null && card.parent === selected()
      ? (card.quotes ?? [])
      : [];
  };
  const previewShown = () => preview()?.shown() ?? false;
  const previewFullscreen = () =>
    platform.idiom !== 'terminal' &&
    canDockPreview() &&
    (preview()?.shown() ?? false) &&
    (preview()?.fullscreen?.() ?? false);
  const closePreview = () => {
    preview()?.close();
  };
  const previewDialog = createPreviewDialog({
    shown: previewShown,
    suppressed: () =>
      settingsOpened() ||
      workspaceMode() !== 'conversations' ||
      (preview()?.modalSuppressed() ?? false),
  });
  const conversationLayout = computed(() =>
    workbenchLayout(
      sidebarWidth(),
      previewFullscreen() ? 0 : sides().length,
      previewShown() && !previewFullscreen(),
    ),
  );
  const sideRoom = () => conversationLayout().sideLimit;
  const visibleSides = () => (conversationLayout().sideOverlay ? 1 : conversationLayout().slots);
  const preferredSide = () => {
    if (!previewShown() || !canDockPreview()) return -1;
    const id = preview()?.selectionConversation?.()?.sessionId;
    return id ? sides().findIndex((pane) => pane.id() === id) : -1;
  };
  const sideVisible = (index: number) => sidePaneVisible(index, visibleSides(), preferredSide());
  const launcherClosed = () =>
    batch(() => {
      assistant.set(null);
      launcherOpened.set(false);
    });
  const closeLauncher = async (
    expectedSessionId?: string,
    current = () => true,
  ): Promise<boolean> => {
    const pane = assistant();
    if (expectedSessionId !== undefined && pane?.id() !== expectedSessionId) return true;
    if (pane) {
      if (blocked()) return false;
      try {
        const owner = pane.handle();
        if (owner && !(await owner.leave(current))) return false;
      } catch (reason) {
        console.warn('Could not close the quick launcher conversation:', reason);
        return false;
      }
      if (expectedSessionId !== undefined && assistant()?.id() !== expectedSessionId) return true;
    }
    if (!current() || assistant() !== pane) return false;
    launcherClosed();
    return true;
  };
  // A conversation is open in one pane at a time, and the popup is one of them.
  const releaseAssistant = (id: string | null, current?: () => boolean) =>
    id !== null && assistant()?.id() === id ? closeLauncher(id, current) : Promise.resolve(true);
  const openElsewhere = (id: string) =>
    sideFor(id) !== undefined || assistant()?.id() === id || sideCard()?.pane()?.id() === id;
  const clearMainSession = async (expected: string): Promise<boolean> => {
    if (selected() !== expected) return true;
    if (!alive || blocked()) return false;
    const owner = session();
    try {
      if (owner && !(await owner.leave())) return false;
      if (selected() !== expected) return true;
      if (!alive || blocked()) return false;
      setSelection({ ...selection(), sessionId: null });
      return true;
    } catch (reason) {
      console.warn('Could not clear the removed conversation:', reason);
      return false;
    }
  };
  const { flushSessionDraft, sessionRemoved, sessionChanged } = createPaneSessionCoordinator(() => [
    {
      sessionId: selected,
      handle: session,
      close: (expected) => clearMainSession(expected),
    },
    ...sides().map((pane) => ({
      sessionId: pane.id,
      handle: pane.handle,
      close: (expected: string) => openSide(pane, null, expected),
    })),
    ...(sideCard()?.pane()
      ? [
          {
            sessionId: sideCard()!.pane()!.id,
            handle: sideCard()!.pane()!.handle,
            close: (expected: string) => closeSideCard(expected),
          },
        ]
      : []),
    ...(assistant()
      ? [
          {
            sessionId: assistant()!.id,
            handle: assistant()!.handle,
            close: (expected: string) => closeLauncher(expected),
          },
        ]
      : []),
    ...(roomWorkspace()?.agentPane ? [roomWorkspace()!.agentPane!()] : []),
  ]);
  const closeSideCard = async (
    expectedSessionId?: string,
    current = () => true,
  ): Promise<boolean> => {
    const card = sideCard();
    if (card === null) return true;
    if (expectedSessionId !== undefined && card.pane()?.id() !== expectedSessionId) return true;
    try {
      const owner = card.pane()?.handle();
      if (owner && !(await owner.leave(current))) return false;
    } catch (reason) {
      console.warn('Could not close the side question:', reason);
      return false;
    }
    if (expectedSessionId !== undefined && sideCard()?.pane()?.id() !== expectedSessionId)
      return true;
    if (!current()) return false;
    if (sideCard() === card) sideCard.set(null);
    return true;
  };
  const sidePane = (id: string, first?: { text: string; quotes: readonly QuoteRef[] }) =>
    createSide(
      id,
      (self) => ({
        ...sideShell(self),
        visible: shell.visible,
        paneVisible: conversationPaneVisible,
        previewDocked: () => false,
        // What a side question links to opens in the window, not in its card.
        openSession: (next) => (next === self.id() ? Promise.resolve(true) : openSession(next)),
        closePane: () => void closeSideCard(),
      }),
      first?.text,
      {
        close: () => void closeSideCard(),
        expand: () =>
          void closeSideCard().then((closed) => {
            if (!closed) return;
            if (sideRoom() > 0) openBeside(id);
            else void openSession(id);
          }),
        side: {
          attach: (reference) => session()?.appendToDraft?.(reference) ?? false,
          detach: (sessionId) => session()?.removeSessionReference?.(sessionId),
        },
      },
      first?.quotes,
    );
  const askBeside = (request: SideQuestionRequest) => {
    if (!alive || blocked()) return;
    void closeSideCard().then((closed) => {
      if (!closed || !alive || blocked()) return;
      const card: SideCard = {
        parent: selected(),
        anchorTop: request.anchorTop,
        quotes: request.quotes,
        pane: signal<SidePane | null>(null),
        // The card stays as its question becomes a conversation.
        render: () => (
          <SideCardFrame>
            <If
              when={card.pane()}
              else={
                <SideAskCard
                  quotes={request.quotes}
                  ask={async (text) => {
                    const id = await request.ask(text);
                    if (alive && sideCard() === card)
                      card.pane.set(sidePane(id, { text, quotes: request.quotes }));
                    // The card closed while its conversation was created: the
                    // question is never sent, so no empty side question stays.
                    else
                      void request
                        .discard(id)
                        .catch((reason) =>
                          console.warn('An unasked side question was not discarded:', reason),
                        );
                  }}
                  close={() => void closeSideCard()}
                />
              }
            >
              {card.pane()!.render()}
            </If>
          </SideCardFrame>
        ),
      };
      sideCard.set(card);
    });
  };
  let sideOpening = 0;
  // A side question's card opens beside the conversation it was asked from, which is
  // selected first. The card open before closes once, and a pane showing the side question
  // gives it up. The last request wins.
  const isUnavailableSession = (reason: unknown): boolean =>
    reason === 'agent_session_unavailable' ||
    (reason instanceof Error && reason.message === 'agent_session_unavailable');
  const openSideQuestion = async (id: string, parent = selected()): Promise<boolean> => {
    const opening = ++sideOpening;
    const generation = ++navigationGeneration;
    const current = () =>
      alive && !blocked() && opening === sideOpening && navigationGeneration === generation;
    if (!current() || parent === null || id === parent) return false;
    const shown = sideCard();
    const needsRoute =
      parent !== selected() || workspaceMode() !== 'conversations' || settingsOpened();
    if (shown?.parent === parent && shown.pane()?.id() === id && selected() === parent)
      return !needsRoute || ((await openSessionOn(rootId(), parent, { generation })) && current());
    let parentKind: 'agent' | 'room' | undefined;
    if (parent !== selected()) {
      try {
        parentKind = session()
          ? await session()!.kind(parent)
          : (await rootClient(rootId()).query('agent', 'observe', { sessionId: parent })).session
              .kind;
      } catch (reason) {
        if (!current()) return false;
        if (isUnavailableSession(reason)) {
          return openSessionOn(rootId(), id, { generation });
        }
        reportRoots(reason);
        return false;
      }
      if (!current()) return false;
    }
    if (
      !(await closeSideCard(undefined, current)) ||
      !current() ||
      !(await releaseAssistant(id, current)) ||
      !current()
    )
      return false;
    const from = sideFor(id);
    if (from && (!(await openSide(from, null, id, current)) || !current())) return false;
    if (
      needsRoute &&
      (!(await openSessionOn(rootId(), parent, { generation, kind: parentKind })) || !current())
    )
      return false;
    if (
      !current() ||
      selected() !== parent ||
      workspaceMode() !== 'conversations' ||
      settingsOpened() ||
      sideCard() !== null ||
      openElsewhere(id)
    )
      return false;
    const pane = sidePane(id);
    sideCard.set({
      parent,
      pane: signal<SidePane | null>(pane),
      render: () => <SideCardFrame>{pane.render()}</SideCardFrame>,
    });
    return true;
  };
  effect(() => {
    const card = sideCard();
    if (card !== null && card.parent !== selected()) void closeSideCard();
  });
  const previewOverlay = () =>
    platform.idiom !== 'terminal' &&
    previewShown() &&
    !previewFullscreen() &&
    !conversationLayout().previewDocked;
  const effectivePreviewShown = () => previewShown() || Boolean(preview()?.stageShown?.());
  const effectivePreviewOverlay = (sideCount: number) =>
    platform.idiom !== 'terminal' &&
    effectivePreviewShown() &&
    !workbenchLayout(sidebarWidth(), sideCount, effectivePreviewShown()).previewDocked;
  const sideCurrentlyVisible = (index: number) =>
    !previewFullscreen() && !previewOverlay() && sideVisible(index);
  const revealExistingSide = (id: string): boolean => {
    const fullscreen = previewFullscreen();
    const targetLayout = fullscreen
      ? workbenchLayout(sidebarWidth(), sides().length, previewShown())
      : conversationLayout();
    const targetPreviewOverlay =
      platform.idiom !== 'terminal' && previewShown() && !targetLayout.previewDocked;
    if (targetPreviewOverlay) return false;

    const existing = sideFor(id);
    if (existing) {
      const existingIndex = sides().indexOf(existing);
      if (existingIndex < 0) return false;
      const targetSlots = targetLayout.sideOverlay ? 1 : targetLayout.slots;
      const targetPreferred = targetLayout.previewDocked ? preferredSide() : -1;
      const plan = planExistingSideReveal(sides(), existingIndex, {
        visibleSlots: targetSlots,
        preferred: targetPreferred,
        previewFullscreen: fullscreen,
        previewOverlay: targetPreviewOverlay,
      });
      if (plan.kind !== 'reveal') return false;
      batch(() => {
        if (plan.exitPreviewFullscreen) preview()?.setFullscreen?.(false);
        if (plan.promoted) sides.set(plan.promoted);
      });
      existing.handle()?.revealConversation?.();
      return true;
    }
    if (sideCard()?.pane()?.id() === id) {
      if (targetLayout.sideOverlay) return false;
      if (fullscreen) preview()?.setFullscreen?.(false);
      sideCard()?.pane()?.handle()?.revealConversation?.();
      return true;
    }
    return false;
  };
  const leavePrimaryAutomations = async (): Promise<boolean> => {
    const guard = preview()?.leaveAutomations;
    if (guard) return guard();
    return !session()?.automationsOpen?.();
  };
  const revealPrimaryConversation = async (current = () => true): Promise<boolean> => {
    if (!alive || blocked() || !current()) return false;
    const targetId = selected();
    if (previewOverlay() || effectivePreviewOverlay(0)) return false;
    const overlayPanes = workbenchLayout(sidebarWidth(), sides().length, effectivePreviewShown())
      .sideOverlay
      ? [...sides()]
      : [];
    for (const overlayPane of overlayPanes) {
      const overlayHandle = overlayPane.handle();
      if (overlayHandle && !(await overlayHandle.leave(current))) return false;
      if (!alive || blocked() || !current() || selected() !== targetId) return false;
    }
    if (effectivePreviewOverlay(0)) return false;
    if (!(await leavePrimaryAutomations())) return false;
    if (!alive || blocked() || !current() || selected() !== targetId || previewOverlay()) {
      return false;
    }
    const closed = new Set(overlayPanes);
    const remaining = sides().filter((side) => !closed.has(side));
    if (
      remaining.length > 0 &&
      workbenchLayout(sidebarWidth(), remaining.length, previewShown()).sideOverlay
    ) {
      return false;
    }
    batch(() => {
      if (overlayPanes.length > 0) sides.set(remaining);
      if (previewFullscreen()) preview()?.setFullscreen?.(false);
    });
    session()?.revealConversation?.();
    return true;
  };
  const openSide = async (
    pane: SidePane,
    id: string | null,
    expectedCurrent?: string,
    current = () => true,
  ): Promise<boolean> => {
    if (expectedCurrent !== undefined && pane.id() !== expectedCurrent) return true;
    if (!alive || blocked() || !(await releaseAssistant(id, current)) || !current()) return false;
    const original = pane.id();
    if (expectedCurrent !== undefined && original !== expectedCurrent) return true;
    if (id !== null && id !== original) {
      const currentIndex = sides().indexOf(pane);
      if (currentIndex < 0 || !sideCurrentlyVisible(currentIndex)) return false;
      if (sideFor(id) || sideCard()?.pane()?.id() === id) {
        return revealExistingSide(id);
      }
    }
    const owner = pane.handle();
    try {
      if (id !== original && owner && !(await owner.leave(current))) return false;
      if (expectedCurrent !== undefined && pane.id() !== expectedCurrent) return true;
      const index = sides().indexOf(pane);
      if (!alive || !current() || blocked() || index < 0 || pane.id() !== original) return false;
      if (id !== null && id !== original) {
        if (!sideCurrentlyVisible(index)) return false;
        if (id === selected()) {
          if (effectivePreviewOverlay(0)) return false;
          const remainingIfOnlyThis = sides().filter((side) => side !== pane);
          const stillCoveredByOverlay =
            remainingIfOnlyThis.length > 0 &&
            workbenchLayout(sidebarWidth(), remainingIfOnlyThis.length, effectivePreviewShown())
              .sideOverlay;
          const extraPanesToClose = stillCoveredByOverlay ? remainingIfOnlyThis : [];
          for (const extraPane of extraPanesToClose) {
            const extraHandle = extraPane.handle();
            if (extraHandle && !(await extraHandle.leave(current))) return false;
            if (
              !alive ||
              !current() ||
              blocked() ||
              sides().indexOf(pane) < 0 ||
              pane.id() !== original ||
              selected() !== id
            ) {
              return false;
            }
          }
          if (effectivePreviewOverlay(0)) return false;
          if (!(await leavePrimaryAutomations())) return false;
          const postIndex = sides().indexOf(pane);
          if (
            !alive ||
            !current() ||
            blocked() ||
            postIndex < 0 ||
            pane.id() !== original ||
            selected() !== id ||
            previewOverlay()
          ) {
            return false;
          }
          const panesToClose = new Set<SidePane>([pane, ...extraPanesToClose]);
          const nextSides = sides().filter((side) => !panesToClose.has(side));
          if (
            nextSides.length > 0 &&
            workbenchLayout(sidebarWidth(), nextSides.length, previewShown()).sideOverlay
          ) {
            return false;
          }
          batch(() => {
            sides.set(nextSides);
            if (previewFullscreen()) preview()?.setFullscreen?.(false);
          });
          session()?.revealConversation?.();
          return true;
        }
        if (sideFor(id) || sideCard()?.pane()?.id() === id) {
          return revealExistingSide(id);
        }
        if (openElsewhere(id)) return false;
      }
      batch(() => {
        if (id === null) {
          sides.set(sides().filter((side) => side !== pane));
        } else {
          const room = sideRoom();
          const destination = Math.min(index, Math.max(0, room - 1));
          if (id !== original || index !== destination) {
            const next = sides().filter((side) => side !== pane);
            next.splice(destination, 0, id === original ? pane : createSide(id));
            sides.set(next);
          }
        }
      });
      return true;
    } catch (reason) {
      console.warn('Could not switch the side conversation:', reason);
      return false;
    }
  };
  const pendingAutomations = signal<{ rootId: string; sessionId: string | null } | null>(null);
  const pendingDraft = signal<{
    rootId: string;
    workspace: AgentWorkspaceSelection;
    label?: string;
  } | null>(null);
  type WslDestination = 'baka' | 'automations' | 'rooms';
  const pendingWsl = signal<{ destination: WslDestination; distro: string } | null>(null);
  const activatingFor = (destination: WslDestination) => {
    const pending = pendingWsl();
    return pending?.destination === destination ? pending.distro : null;
  };
  const pendingOpenBaka = new Map<string, Promise<string | null>>();

  const ensureBakaSession = (targetRootId: string): Promise<string | null> => {
    const inFlight = pendingOpenBaka.get(targetRootId);
    if (inFlight) return inFlight;
    const task = (async (): Promise<string | null> => {
      const mountedSession = activeViewOwner()?.rootId === targetRootId ? session() : null;
      if (mountedSession?.openBaka) {
        return await mountedSession.openBaka();
      }
      const targetRoot = roots().find((root) => root.rootId === targetRootId);
      const value =
        targetRoot?.kind === 'remote'
          ? bakaOpens.get(targetRootId, 'openBaka')
            ? await bakaOpens.retry(targetRootId, 'openBaka')
            : await bakaOpens.start(targetRootId, 'openBaka', {})
          : await (async () => {
              const reply = await mutateRoot(rootWrite(targetRootId, 'openBaka', {}));
              if (reply.kind === 'rejected') throw new Error(reply.error);
              return reply.value;
            })();
      if (value.kind !== 'opened') {
        throw new UiError('Baka could not be opened: {reason}', {
          reason: value.reason ?? value.kind,
        });
      }
      return value.sessionId;
    })().finally(() => {
      if (pendingOpenBaka.get(targetRootId) === task) pendingOpenBaka.delete(targetRootId);
    });
    pendingOpenBaka.set(targetRootId, task);
    return task;
  };

  effect(() => {
    const targetAutomations = pendingAutomations();
    const owner = activeViewOwner();
    const currentSession = session();
    if (!targetAutomations || !owner || !currentSession) return;
    if (owner.rootId !== targetAutomations.rootId) return;
    untracked(() => {
      currentSession.openAutomations?.(targetAutomations.sessionId);
      pendingAutomations.set(null);
    });
  });

  effect(() => {
    const targetDraft = pendingDraft();
    const owner = activeViewOwner();
    const currentSession = session();
    if (!targetDraft || !owner || !currentSession) return;
    if (owner.rootId !== targetDraft.rootId) return;
    untracked(() => {
      const apply = currentSession.openDraft?.(targetDraft.workspace, targetDraft.label);
      if (!apply) {
        if (pendingDraft() === targetDraft) pendingDraft.set(null);
        return;
      }
      void Promise.resolve(apply).finally(() => {
        if (alive && pendingDraft() === targetDraft) pendingDraft.set(null);
      });
    });
  });

  const switchSelection = async (
    next: Selection,
    isLatest: () => boolean,
    options?: {
      preserveStageOpen?: boolean;
      anchor?: RecallAnchor;
      automations?: { rootId: string; sessionId: string | null } | null;
      draft?: { rootId: string; workspace: AgentWorkspaceSelection; label?: string } | null;
    },
  ) => {
    cancelRoomOpen();
    if (!options?.preserveStageOpen) cancelStageOpen();
    const original = selection();
    const current = () => isLatest() && selection() === original;
    const changesRoot = original.rootId !== next.rootId;
    const leavingPanes = changesRoot || next.kind === 'room';
    const panes = () => [
      session(),
      ...sides().map((pane) => pane.handle()),
      sideCard()?.pane()?.handle(),
    ];
    try {
      if (leavingPanes) {
        if ((await Promise.all(panes().map((pane) => pane?.leave(current)))).includes(false))
          return false;
        if (!current() || !(await closeLauncher(undefined, current)) || !current()) return false;
      }
      if (original.kind === 'room') {
        if (!(await leaveRoomWorkspace(current))) return false;
        if (!current()) return false;
        // Rooms stays mounted while Conversations shows; its side conversation must not, or the
        // session would be open in two panes.
        const side = leavingPanes ? undefined : roomWorkspace()?.agentPane?.();
        const sideId = side?.sessionId() ?? null;
        if (side && sideId !== null && !(await side.close(sideId))) return false;
        if (!current()) return false;
      }
      if (!leavingPanes) {
        const id = next.sessionId;
        if (!current() || !(await releaseAssistant(id, current))) return false;
        if (id !== null) {
          const from = sideFor(id);
          if (from && !(await openSide(from, null, id, current))) return false;
          if (sideCard()?.pane()?.id() === id && !(await closeSideCard(id, current))) return false;
        }
        if (!current()) return false;
        const leavingAutomations =
          !options?.automations &&
          (pendingAutomations() !== null || Boolean(session()?.automationsOpen?.()));
        if (
          (id !== original.sessionId || leavingAutomations) &&
          session() &&
          !(await session()!.leave(current))
        )
          return false;
        if (leavingAutomations && id === original.sessionId) {
          session()?.closeAutomations?.();
        }
      }
      if (
        original.kind === 'agent' &&
        (leavingPanes || (original.sessionId !== next.sessionId && !session()))
      ) {
        const stage = preview();
        if (stage?.confirmLeaveSession) {
          const valid = () => current() && preview() === stage;
          const ids = leavingPanes
            ? [original.sessionId, ...besides(), sideCard()?.pane()?.id()]
            : [original.sessionId];
          for (const id of ids) {
            if (id && !(await stage.confirmLeaveSession(id, valid))) return false;
          }
          if (!valid()) return false;
        }
      }
      if (leavingPanes && panes().some((pane) => pane?.hasUnsavedDraft?.())) return false;
      if (!current()) return false;
      if (changesRoot) {
        preview()?.hide?.();
        batch(() => {
          sides.set([]);
          sideCard.set(null);
          session.set(null);
          preview.set(null);
          roomWorkspace.set(null);
          roomsRoot.set(next.kind === 'room' ? next.rootId : null);
        });
      } else if (
        original.kind === 'room' &&
        next.kind === 'room' &&
        next.sessionId &&
        roomWorkspace()
      ) {
        // selectRoom only accepts a route that is already a room; from Conversations the
        // selection below opens it.
        if (!(await roomWorkspace()!.open(next.sessionId)) || !isLatest()) return false;
      }
      if (next.kind === 'agent' && next.sessionId !== original.sessionId) lastAgent.set(next);
      else if (changesRoot) lastAgent.set(null);
      const nextRoot = roots().find((root) => root.rootId === next.rootId);
      batch(() => {
        resetSettingsClosedState();
        activatingWsl.set(null);
        wslError.set(null);
        pendingAutomations.set(options?.automations ?? null);
        pendingDraft.set(options?.draft ?? null);
        pendingWsl.set(null);
        if (next.kind === 'agent' && preferredSide() >= 0)
          preview()?.selectionConversation?.()?.dismiss();
        setSelection(next, options?.anchor);
        if (changesRoot) {
          if (nextRoot?.kind === 'wsl') {
            const distro = nextRoot.wslDistro ?? null;
            activeWslDistro.set(distro);
            persistWslDistro(distro);
          } else {
            activeWslDistro.set(null);
            persistWslDistro(null);
          }
        }
      });
      return true;
    } catch (reason) {
      reportRoots(reason);
      return false;
    }
  };
  const openSessionOn = async (
    targetRoot: string,
    id: string | null,
    options?: { generation?: number; kind?: 'agent' | 'room' },
  ): Promise<boolean> => {
    const generation = options?.generation ?? ++navigationGeneration;
    const current = () => alive && !blocked() && navigationGeneration === generation;
    try {
      const kind =
        options?.kind ??
        (id === null
          ? 'agent'
          : targetRoot === rootId() && session()
            ? await session()!.kind(id)
            : (await rootClient(targetRoot).query('agent', 'observe', { sessionId: id })).session
                .kind);
      if (
        !current() ||
        !(await switchSelection({ rootId: targetRoot, sessionId: id, kind }, current))
      )
        return false;
      if (current() && target()?.rootId !== targetRoot) chooseTarget(targetRoot);
      if (kind !== 'room' || !id || roomWorkspace()) return current();
      return new Promise<boolean>((resolve) => pendingRoom.set({ id, resolve }));
    } catch (reason) {
      reportRoots(reason);
      return false;
    }
  };
  const openSession = (id: string | null): Promise<boolean> => openSessionOn(rootId(), id);
  if (ownTitleBar) {
    const pressed = signal<{ rootId: string; sessionId: string } | null>(null);
    watchNotificationPress((rootId, sessionId) => {
      mainWindow?.focus();
      pressed.set({ rootId, sessionId });
    });
    effect(() => {
      const target = pressed();
      if (!target || !runtime.ready() || blocked()) return;
      pressed.set(null);
      untracked(() => {
        void openSessionOn(target.rootId, target.sessionId).then((opened) => {
          if (opened) session()?.revealConversation?.();
        });
      });
    });
  }
  const openScoped = async (ref: Selection, anchor?: RecallAnchor) => {
    const generation = ++navigationGeneration;
    const current = () => alive && !blocked() && navigationGeneration === generation;
    const opened = await switchSelection(ref, current, { anchor });
    if (opened && current() && target()?.rootId !== ref.rootId) chooseTarget(ref.rootId);
    return opened;
  };
  const computerTarget = () => ({
    computerFilter: computerFilter(),
    activeRootId: rootId(),
    localRootId: platform.os === 'web' ? null : localRootId,
    roots: roots(),
  });
  const resolveFeatureTargetRoot = (explicitRootId?: string | null): string | null =>
    explicitRootId ?? resolveMultiComputerTargetRoot(computerTarget());
  const openBakaOn = (explicitRootId?: string | null) => {
    if (!alive || blocked()) return;
    const targetRootId = resolveFeatureTargetRoot(explicitRootId);
    if (!targetRootId) return;
    const generation = ++navigationGeneration;
    const current = () => alive && !blocked() && navigationGeneration === generation;
    if (isCompactViewport()) setSidebarExpanded(false);
    void (async () => {
      try {
        const opened = await selectBakaOnRoot({
          rootId: targetRootId,
          activeSessionId: () => {
            const state = rootCatalog.bakaStates().get(targetRootId);
            if (state) return state.activeSessionId;
            return activeViewOwner()?.rootId === targetRootId
              ? (session()?.activeBakaSessionId?.() ?? null)
              : null;
          },
          ensureBakaSession,
          switchSelection,
          current,
        });
        if (opened && current() && target()?.rootId !== targetRootId) chooseTarget(targetRootId);
      } catch (reason) {
        if (alive) {
          toast.show({
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open the conversation.')),
          });
        }
      }
    })();
  };
  const openAutomationsOn = (
    explicitRootId?: string | null,
    sessionFilter: string | null = null,
  ) => {
    if (!alive || blocked()) return;
    const targetRootId = resolveFeatureTargetRoot(explicitRootId);
    if (!targetRootId) return;
    if (isCompactViewport()) setSidebarExpanded(false);
    const mountedSession = session();
    if (
      workspaceMode() === 'conversations' &&
      !settingsOpened() &&
      rootId() === targetRootId &&
      activeViewOwner()?.rootId === targetRootId &&
      mountedSession
    ) {
      ++navigationGeneration;
      pendingAutomations.set(null);
      pendingWsl.set(null);
      mountedSession.openAutomations?.(sessionFilter);
      return;
    }
    const generation = ++navigationGeneration;
    const current = () => alive && !blocked() && navigationGeneration === generation;
    const nextSessionId =
      rootId() === targetRootId && selection().kind === 'agent' ? selection().sessionId : null;
    void (async () => {
      const opened = await switchSelection(
        { rootId: targetRootId, sessionId: nextSessionId, kind: 'agent' },
        current,
        { automations: { rootId: targetRootId, sessionId: sessionFilter } },
      );
      if (!opened || !current()) return;
      if (target()?.rootId !== targetRootId) chooseTarget(targetRootId);
    })();
  };
  const activateWslFor = async (destination: WslDestination, distro: string) => {
    if (!alive || blocked()) return;
    const generation = ++navigationGeneration;
    const request = { destination, distro };
    pendingWsl.set(request);
    try {
      const confirmed = await activateWsl(distro);
      if (!alive) return;
      replaceDistroRoot(distro, confirmed);
      void refreshRoots().catch(reportRoots);
      if (generation !== navigationGeneration) return;
      switch (destination) {
        case 'baka':
          return openBakaOn(confirmed.rootId);
        case 'automations':
          return openAutomationsOn(confirmed.rootId, null);
        case 'rooms':
          return openRoomsOn(confirmed.rootId);
      }
    } catch (reason) {
      if (alive && generation === navigationGeneration)
        toast.show({
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not connect to WSL.')),
        });
    } finally {
      if (alive) {
        if (pendingWsl() === request) pendingWsl.set(null);
        void listWslEnvironments()
          .then((latest) => {
            if (alive) wslEnvs.set(latest);
          })
          .catch(reportRoots);
      }
    }
  };
  const showLocal = async (options?: { preserveStageOpen?: boolean }) => {
    const generation = ++navigationGeneration;
    if (
      await switchSelection(
        { rootId: localRootId, sessionId: null, kind: 'agent' },
        () => alive && !blocked() && generation === navigationGeneration,
        options,
      )
    ) {
      if (localRoot()) chooseTarget(localRootId);
    }
  };
  const createScoped = async (root: RootInfo, workspace?: AgentWorkspaceSelection) => {
    if (
      creating() ||
      blocked() ||
      !canWrite(root) ||
      !roots().find(({ rootId }) => rootId === root.rootId)?.connected
    )
      return;
    const navigation = navigationGeneration;
    creating.set(true);
    try {
      const { rootId } = root;
      const result = await (async () => {
        if (creates.get(rootId, 'create')) return creates.retry(rootId, 'create');
        if (!workspace) throw new UiError('Could not open the conversation.');
        const client = rootClient(rootId);
        const backend = await resolveScopedCreateBackend({
          hasSettings: root.endpoints.includes('settings'),
          recentModel: () => rootRecentModel(rootId),
          checkModel: (candidate) => client.query('agent', 'model', { backend: candidate }),
          defaultTarget: async () => {
            const page = await client.query('settings', 'connections', { kind: 'start' });
            return page.kind === 'ready' ? (page.defaultTarget ?? null) : null;
          },
        });
        const input = {
          kind: 'agent' as const,
          automaticTitle: true,
          title: tr('New conversation'),
          labels: [],
          workspace,
          ...(backend ? { backend } : {}),
        };
        if (root.kind === 'remote') return creates.start(rootId, 'create', input);
        const reply = await mutateRoot(rootWrite(rootId, 'create', input));
        if (reply.kind === 'rejected') throw new Error(reply.error);
        return reply.value;
      })();
      await showCreated(rootId, result, navigation);
    } catch (reason) {
      if (alive)
        toast.show({
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not open the conversation.')),
        });
    } finally {
      creating.set(false);
    }
  };
  const showCreated = async (
    rootId: string,
    result: Output<'agent', 'create'>,
    navigation: number,
  ) => {
    if (result.kind !== 'created') throw new UiError('Could not open the conversation.');
    if (alive && navigation === navigationGeneration)
      await openScoped({ rootId, sessionId: result.session.id, kind: result.session.kind });
  };
  const resumeRootWrites = (root: RootInfo, navigation: number) => {
    const { rootId } = root;
    const report = (fallback: MessageKey) => (reason: unknown) => {
      if (alive)
        toast.show({
          tone: 'danger',
          message: renderText(errorText(reason, fallback)),
        });
    };
    const create = creates.get(rootId, 'create');
    if (create && !creates.running(create))
      void creates
        .retry(rootId, 'create')
        .then((result) => showCreated(rootId, result, navigation))
        .catch(report('Could not open the conversation.'));
    const bakaOpen = bakaOpens.get(rootId, 'openBaka');
    if (bakaOpen && !bakaOpens.running(bakaOpen))
      void bakaOpens.retry(rootId, 'openBaka').catch(() => {});
  };
  async function loadRootWrites(root: RootInfo, navigation: number, reconnect = false) {
    const { rootId } = root;
    if (root.kind !== 'remote' || (!reconnect && writeLoads().has(rootId))) return;
    const load = Symbol();
    writeLoads.update((previous) => new Map(previous).set(rootId, load));
    const current = () => alive && writeLoads().get(rootId) === load;
    try {
      const writes = await pendingRootWrites(rootId);
      if (!current()) return;
      batch(() => {
        creates.restore(
          writes.flatMap((write) =>
            write.method === 'create' ? [{ scope: 'create', write }] : [],
          ),
        );
        bakaOpens.restore(
          writes.flatMap((write) =>
            write.method === 'openBaka' ? [{ scope: 'openBaka', write }] : [],
          ),
        );
        writeLoads.update((previous) => new Map(previous).set(rootId, true));
      });
    } catch (reason) {
      if (!current()) return;
      writeLoads.update((previous) => {
        const next = new Map(previous);
        next.delete(rootId);
        return next;
      });
      toast.show({
        tone: 'danger',
        message: renderText(errorText(reason, 'Could not load computers.')),
        actions: [{ label: tr('Retry'), onPress: checkConnections }],
      });
      return;
    }
    resumeRootWrites(root, navigation);
  }
  let pickerInstance = 0;
  const pickingFolder = signal(false);
  const creationBlocked = () =>
    creating() || blocked() || picker() !== null || pickingFolder() || connection();
  const openDraftOn = (root: RootInfo, workspace: AgentWorkspaceSelection, label?: string) => {
    if (platform.idiom === 'terminal') {
      void createScoped(root, workspace);
      return;
    }
    if (!alive || blocked()) return;
    if (!root.connected || !root.endpoints.includes('agent') || !canWrite(root)) {
      toast.show({
        tone: 'danger',
        message: renderText(tr('Could not open the conversation.')),
      });
      return;
    }
    if (isCompactViewport()) setSidebarExpanded(false);
    chooseTarget(root.rootId);
    const generation = ++navigationGeneration;
    const current = () => alive && !blocked() && navigationGeneration === generation;
    const resolvedLabel =
      label ??
      (workspace.kind === 'directory' || workspace.kind === 'project' ? workspace.path : undefined);
    void switchSelection({ rootId: root.rootId, sessionId: null, kind: 'agent' }, current, {
      draft: { rootId: root.rootId, workspace, label: resolvedLabel },
    });
  };
  const openRootPicker = async (root: RootInfo) => {
    if (!ownTitleBar || !root.hostFs) {
      picker.set({ root, instance: ++pickerInstance });
      return;
    }
    pickingFolder.set(true);
    let chosenPath: string | null = null;
    try {
      const folderParams = root.wslDistro ? { wslDistro: root.wslDistro } : {};
      chosenPath = await nativeShell.call('workspace.chooseFolder', folderParams, {
        timeout: 0,
      });
    } catch (reason) {
      if (alive) reportRoots(reason);
      return;
    } finally {
      if (alive) pickingFolder.set(false);
    }
    if (!chosenPath || !alive) return;
    const dest = roots().find((r) => r.rootId === root.rootId);
    if (!dest?.connected || !dest.endpoints.includes('agent') || !canWrite(dest)) {
      reportRoots(new UiError('Could not open the conversation.'));
      return;
    }
    openDraftOn(dest, { kind: 'directory', path: chosenPath }, chosenPath);
  };
  const newScoped = () => {
    const root = target();
    if (
      !root?.connected ||
      !root.endpoints.includes('agent') ||
      !canWrite(root) ||
      creationBlocked()
    )
      return;
    if (retryCreation()) {
      void createScoped(root);
      return;
    }
    const chosen = checkout();
    if (chosen?.rootId === root.rootId) {
      const { path, projectId } = chosen;
      const workspace: AgentWorkspaceSelection = projectId
        ? { kind: 'project', path, projectId }
        : { kind: 'directory', path };
      openDraftOn(root, workspace, path);
    } else {
      void openRootPicker(root);
    }
  };
  const newConversationOn = (targetId: string, nextCheckout?: ProjectCheckout) => {
    const root = roots().find((r) => r.rootId === targetId);
    if (!root || !root.connected || !root.endpoints.includes('agent') || creationBlocked()) return;
    chooseTarget(root.rootId, nextCheckout);
    if (nextCheckout) {
      const workspace: AgentWorkspaceSelection = nextCheckout.projectId
        ? { kind: 'project', path: nextCheckout.path, projectId: nextCheckout.projectId }
        : { kind: 'directory', path: nextCheckout.path };
      openDraftOn(root, workspace, nextCheckout.path);
    } else {
      void openRootPicker(root);
    }
  };
  const newConversationMulti = () => {
    if (creationBlocked()) return;
    const connected = roots().filter(
      (r) => r.connected && r.endpoints.includes('agent') && canWrite(r),
    );
    if (connected.length === 0) return;
    const preferred =
      connected.find((r) => r.rootId === rootId()) ??
      connected.find((r) => r.kind === 'local') ??
      connected[0]!;
    const targets: WorkspacePickerTarget[] = connected.map((r) => ({
      rootId: r.rootId,
      name: r.name,
      kind: r.kind,
      hostFs: r.hostFs,
      wslDistro: r.wslDistro,
      query: rootClient(r.rootId).query,
    }));
    picker.set({ root: preferred, targets, instance: ++pickerInstance });
  };
  const fleetNew = () => {
    if (workspaceMode() !== 'conversations' || settingsOpened()) return false;
    const route = resolveNewConversationRoute({
      computerFilter: computerFilter(),
      activeRootId: rootId(),
      localRootId: platform.os === 'web' ? null : localRootId,
      roots: roots(),
      isWeb: platform.os === 'web',
    });
    if (route.kind === 'on-root') {
      newConversationOn(route.rootId);
      return true;
    }
    if (route.kind === 'multi') {
      newConversationMulti();
      return true;
    }
    return false;
  };
  cleanup(routeRootCreation(fleetNew));
  effect(() => {
    if (platform.os === 'web' && workspaceMode() === 'conversations' && !settingsOpened())
      cleanup(keymap.bind('mod+n', fleetNew, { when: 'always', overFocused: true }));
  });
  const vacate = (id: string) => {
    const side = sideFor(id);
    if (side) return openSide(side, null);
    return selected() === id ? openSession(null) : Promise.resolve(true);
  };
  const showSession = async (id: string) => {
    if (!(await openSession(id))) return false;
    mainWindow?.focus();
    return true;
  };
  const openMainStageUri = async (
    uri: string,
    options?: { scope?: 'local' | 'current' },
  ): Promise<boolean> => {
    const trimmed = uri.trim();
    if (!trimmed || !alive || blocked()) return false;
    cancelStageOpen();
    const generation = stageOpenGeneration;
    const stillCurrent = () => alive && !blocked() && stageOpenGeneration === generation;
    const targetRuntime = options?.scope === 'local' ? runtime : viewRuntime();
    if (!targetRuntime || !stillCurrent()) return false;
    const sameRuntime = viewRuntime() === targetRuntime;
    if (
      targetRuntime.viewState?.(configuration.preview, conversationPreviewView) === 'unavailable' ||
      (sameRuntime && preview()?.workspaceState?.() === 'unavailable')
    ) {
      return false;
    }
    const needsSwitch =
      (options?.scope === 'local' && !isLocal()) || workspaceMode() !== 'conversations';
    if (settingsOpened()) {
      navigationGeneration++;
      resetSettingsClosedState();
    }
    if (needsSwitch) mainWindow?.focus();
    if (options?.scope === 'local' && !isLocal()) {
      await showLocal({ preserveStageOpen: true });
      if (!stillCurrent() || !isLocal()) return false;
    }
    if (workspaceMode() !== 'conversations') {
      const switched = await switchWorkspace('conversations', { preserveStageOpen: true });
      if (!switched || !stillCurrent()) return false;
    }
    if (preview()?.leaveAutomations) {
      const left = await preview()!.leaveAutomations!(() => mainWindow?.focus());
      if (!left || !stillCurrent()) return false;
    }
    const state = stageTargetState(targetRuntime);
    if (state === 'unavailable') return false;
    if (state === 'ready') {
      let opened = false;
      try {
        opened = targetRuntime.openStageUri(trimmed);
        if (opened) mainWindow?.focus();
      } catch (reason) {
        console.warn('Could not open stage URI:', reason);
        opened = false;
      }
      return opened;
    }
    return new Promise<boolean>((resolve) => {
      pendingStageUri.set({ uri: trimmed, targetRuntime, resolve });
    });
  };
  const connectionDetails = signal(false);
  const connectionDiagnostic = () => {
    const reason = runtime.updateError();
    return reason instanceof Error ? reason.message : String(reason);
  };
  const CONNECTION_TOAST_ID = 'workbench.connection-interrupted';
  effect(() => {
    if (platform.idiom === 'terminal') return;
    currentLocale();
    const reason = runtime.updateError();
    if (reason === null || appUpdater.isInstalling()) {
      toast.dismiss(CONNECTION_TOAST_ID);
      return;
    }
    toast.upsert(CONNECTION_TOAST_ID, {
      tone: 'warning',
      persistent: true,
      dismissible: false,
      message: tr('Connection interrupted. Reconnect to continue; your draft is kept.'),
      details: {
        label: tr('Details'),
        text: connectionDiagnostic(),
      },
      actions: [
        {
          label: tr('Retry'),
          primary: true,
          dismissOnPress: false,
          onPress: runtime.retryUpdates,
        },
      ],
    });
  });
  cleanup(() => {
    toast.dismiss(CONNECTION_TOAST_ID);
  });
  const conversationPaneVisible = () =>
    shell.visible() && !menuOpen() && !previewFullscreen() && !previewDialog();
  const conversationSidebarDocked = () => sidebarExpanded() && conversationLayout().canDock;
  const whatsNewMobileDrawerOpen = () =>
    !settingsOpened() && isCompactViewport() && sidebarExpanded();
  const sidebarHover = createSidebarHover(
    () =>
      !sidebarExpanded() && conversationLayout().canDock && conversationPaneVisible() && !blocked(),
  );
  const roomDirectory: RoomDirectory = {
    rootId,
    roots,
    mentionWindow: rootCatalog.mentionWindow,
    async searchAgents(rootId, query) {
      const page = await rootClient(rootId).query('agent', 'list', {
        kind: 'agent',
        filter: 'all',
        scope: { kind: 'all' },
        position: { kind: 'start' },
        titleQuery: query,
      });
      return page.sessions;
    },
    async observeSession(rootId, sessionId) {
      return (await rootClient(rootId).query('agent', 'observe', { sessionId })).session;
    },
    async openAgent(targetRootId, sessionId) {
      const found = roots().find((root) => root.rootId === targetRootId);
      if (!found?.connected || !found.endpoints.includes('agent')) {
        reportRoots(new UiError('Could not open the conversation.'));
        return false;
      }
      return openSessionOn(targetRootId, sessionId);
    },
    bakaSessionId: (targetRootId) => rootCatalog.bakaStates().get(targetRootId)?.sessionId ?? null,
    openBaka: (targetRootId) =>
      ensureBakaSession(targetRootId).catch((reason) => {
        if (alive) {
          toast.show({
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not open the conversation.')),
          });
        }
        return null;
      }),
  };
  const defaultSettingsRootId = (page?: string): string | null => {
    if (isLocalOnlySettingsPage(page)) return localRootId;
    if (currentRoot()?.connected) return rootId();
    if (platform.os !== 'web') return localRootId;
    return roots().find((r) => r.connected)?.rootId ?? null;
  };
  const openSettingsFor = (targetId: string | null, model?: ModelSelection, page?: string) => {
    menuOpen.set(false);
    if (!alive || blocked()) return;
    const resolvedTarget = isLocalOnlySettingsPage(page) ? localRootId : targetId;
    if (
      settingsOpened() &&
      resolvedTarget === activeSettingsRootId() &&
      model === undefined &&
      page === undefined
    ) {
      return;
    }
    const apply = () => {
      if (!alive || blocked()) return;
      cancelStageOpen();
      navigationGeneration++;
      settingsWslGen++;
      batch(() => {
        settingsActivatingWsl.set(null);
        pendingWsl.set(null);
        settingsRootId.set(resolvedTarget);
        settingsModel.set(model);
        settingsPage.set(page);
        settingsNavigation.set(settingsNavigation() + 1);
        if (!settingsMounted()) settingsMounted.set(true);
        settingsOpened.set(true);
      });
    };
    if (settingsOpened() && resolvedTarget !== activeSettingsRootId()) {
      const guard = settingsHandle();
      if (guard?.busy()) return;
      if (guard) {
        guard.leave(apply);
        return;
      }
    }
    apply();
  };
  if (ownTitleBar)
    cleanup(
      subscribeRoomInviteLinks((uri) => {
        mainWindow?.focus();
        openRoomJoin(uri);
      }),
    );
  effect(() => {
    if (roomInviteNavigation()?.kind !== 'relay') return;
    roomInviteNavigation.set(null);
    openSettingsFor(localRootId, undefined, 'remote-access#relays');
  });
  const closeSettings = () => {
    if (!alive || blocked()) return;
    navigationGeneration++;
    resetSettingsClosedState();
    void discover();
  };
  const applySettingsComputer = (nextRootId: string) => {
    if (!alive || blocked() || !settingsOpened()) return;
    settingsWslGen++;
    batch(() => {
      settingsActivatingWsl.set(null);
      settingsRootId.set(nextRootId);
      settingsModel.set(undefined);
      settingsPage.set(undefined);
      settingsNavigation.set(settingsNavigation() + 1);
    });
  };
  const switchSettingsComputer = (nextRootId: string) => {
    if (!alive || blocked()) return;
    const guard = settingsHandle();
    if (guard?.busy()) return;
    if (guard) guard.leave(() => applySettingsComputer(nextRootId));
    else applySettingsComputer(nextRootId);
  };
  const startWslForSettings = (distro: string) => {
    if (!alive || blocked() || !settingsOpened()) return;
    const gen = ++settingsWslGen;
    settingsActivatingWsl.set(distro);
    const syncWsl = () =>
      void listWslEnvironments()
        .then((latest) => {
          if (alive) wslEnvs.set(latest);
        })
        .catch(() => {});
    void activateWsl(distro)
      .then((confirmed) => {
        if (!alive) return;
        replaceDistroRoot(distro, confirmed);
        void refreshRoots().catch(reportRoots);
        syncWsl();
        if (settingsWslGen !== gen || !settingsOpened()) return;
        applySettingsComputer(confirmed.rootId);
      })
      .catch((reason) => {
        if (!alive) return;
        syncWsl();
        if (settingsWslGen !== gen || !settingsOpened()) return;
        settingsActivatingWsl.set(null);
        toast.show({
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not connect to WSL.')),
        });
      });
  };
  const activateWslForSettings = (distro: string) => {
    if (!alive || blocked()) return;
    const guard = settingsHandle();
    if (guard?.busy()) return;
    if (guard) guard.leave(() => startWslForSettings(distro));
    else startWslForSettings(distro);
  };
  const showSettingsComputerSwitcher = () =>
    hasMultiComputer() ||
    (activeSettingsRootId() !== null &&
      (platform.os === 'web' || activeSettingsRootId() !== localRootId));
  effect(() => {
    if (!settingsOpened() || settingsOwner() !== null) return;
    cleanup(keymap.bind('escape', () => closeSettings(), { when: 'always' }));
  });
  const shell: ConversationShell = {
    roomDirectory,
    get fleet() {
      return fleet;
    },
    sessionId: selected,
    visible: () => workspaceMode() === 'conversations' && !settingsOpened(),
    paneVisible: () => conversationPaneVisible() && !conversationLayout().sideOverlay,
    blocked,
    connectionLost: () =>
      !appUpdater.isInstalling() &&
      (viewRuntime()?.updateError() != null || (!isLocal() && !currentRoot()?.connected)),
    openSession,
    openSettings(model, page) {
      if (settingsOpened() && model === undefined && page === undefined) return;
      openSettingsFor(defaultSettingsRootId(page), model, page);
    },
    sidebarShown: sidebarExpanded,
    ...(sidebarHover && { sidebarHover: sidebarHover.hover }),
    sidebarDocked: () => conversationLayout().canDock,
    previewDocked: () =>
      (previewShown() && canDockPreview()) ||
      Math.min(conversationLayout().slots, sides().length) > 0,
    showSidebar() {
      if (blocked()) return;
      sidebarHover?.close();
      setSidebarExpanded(true);
    },
    hideSidebar() {
      if (!blocked()) setSidebarExpanded(false);
    },
    dismissRoute() {
      if (!settingsOpened() || blocked()) return false;
      navigationGeneration++;
      resetSettingsClosedState();
      void discover();
      return true;
    },
    get openBeside() {
      return sideRoom() > 0 ? openBeside : undefined;
    },
    besideSessionIds,
    ...(platform.idiom === 'terminal'
      ? {}
      : {
          askBeside,
          openSideQuestion,
          sideQuestionId: () => sideCard()?.pane()?.id() ?? null,
          pendingSideQuotes,
        }),
    flushSessionDraft,
    sessionRemoved,
    sessionChanged,
  };
  cleanup(
    registerDesktopLeaseSystemPermissionsOpener(() => {
      void revealFromLauncher({ opened: launcherOpened, close: closeLauncher }, () => {
        shell.openSettings(undefined, 'system-permissions');
        mainWindow?.focus();
      });
    }),
  );
  cleanup(
    registerPluginErrorRecovery({
      isRemote: () =>
        platform.os !== 'web' &&
        (settingsOpened()
          ? activeSettingsRootId() !== null && activeSettingsRootId() !== localRootId
          : rootId() !== localRootId),
      switchToLocal: () => {
        if (settingsOpened()) {
          applySettingsComputer(localRootId);
        } else {
          void showLocal();
        }
      },
      canOpenSettings: () => !settingsOpened(),
      openSettings: () => {
        openSettingsFor(platform.os !== 'web' ? localRootId : defaultSettingsRootId());
      },
    }),
  );
  let trayLauncherControls: {
    toggle(options?: TrayLauncherToggleOptions): void;
    launch(key: string): void;
  } | null = null;
  const runTrayActionLeavingSettings = (action: () => void) => {
    if (!alive || blocked()) return;
    if (!settingsOpened()) {
      action();
      return;
    }
    const guard = settingsHandle();
    if (guard?.busy()) return;
    const proceed = () => {
      if (!alive || blocked()) return;
      if (settingsOpened()) closeSettings();
      action();
    };
    if (guard) {
      guard.leave(proceed);
      return;
    }
    proceed();
  };
  cleanup(
    registerTrayActions({
      newConversation: () => {
        runTrayActionLeavingSettings(() => newConversationOn(localRootId));
      },
      toggleLauncher: (options) => {
        trayLauncherControls?.toggle(options);
      },
      openMakaBaka: () => {
        runTrayActionLeavingSettings(() => openBakaOn(localRootId));
      },
      openSettings: (page) => {
        shell.openSettings(undefined, page);
      },
      checkForUpdates: () => {
        void appUpdater.check();
        shell.openSettings(undefined, 'general');
      },
      openUpdates: () => {
        shell.openSettings(undefined, 'general');
      },
      quickToolsEnabled: () => props.quick.enabled(),
      launcherShortcut: () => props.quick.commands.launcher(),
      quickToolEntries: () =>
        props.quick.entries().map((item) => {
          const shortcut = props.quick.commands.choice(item.key)?.shortcut;
          return {
            key: item.key,
            title: item.entry.title,
            pluginTitle: quickPluginName(item.tool),
            ...(shortcut ? { shortcut } : {}),
          };
        }),
      launchQuickTool: (key) => {
        trayLauncherControls?.launch(key);
      },
    }),
  );
  const topChromeSidebar = createTopChromeSidebar({
    mode: workspaceMode,
    blocked,
    rooms: () => roomWorkspace()?.sidebar ?? null,
    conversations: () => session()?.sidebar ?? null,

    fallback: {
      shown: () => conversationSidebarDocked() || menuOpen(),
      toggle: () => {
        sidebarHover?.close();
        setSidebarExpanded(!sidebarExpanded());
      },
      ...(sidebarHover && { hover: sidebarHover.hover }),
    },
  });
  const toggleSidebar = () => {
    if (blocked() || hasOpenModalSurface()) return;
    if (isCompactViewport()) menuOpen.set(!menuOpen());
    else topChromeSidebar.toggle();
  };
  effect(() => {
    if (terminal || settingsOpened() || hasOpenModalSurface()) return;
    return keymap.bind(sidebarShortcut, toggleSidebar, { when: 'always', overFocused: true });
  });
  const switchWorkspace = (
    mode: 'conversations' | 'rooms',
    options?: { preserveStageOpen?: boolean },
  ) => {
    menuOpen.set(false);
    if (mode === workspaceMode()) {
      resetSettingsClosedState();
      return Promise.resolve(true);
    }
    if (!alive || blocked()) return Promise.resolve(false);
    const generation = ++navigationGeneration;
    const previous = lastAgent();
    return switchSelection(
      {
        rootId: rootId(),
        kind: mode === 'rooms' ? 'room' : 'agent',
        sessionId:
          mode === 'rooms'
            ? lastRoomId(rootId())
            : previous?.rootId === rootId()
              ? previous.sessionId
              : null,
      },
      () => alive && !blocked() && generation === navigationGeneration,
      options,
    );
  };
  let modeSlideSeq = 0;
  let lastWorkspaceMode = untracked(workspaceMode);
  const modeSwitchVisible = () => !settingsOpened() && sidebarExpanded();
  const modeSlide = signal<{
    seq: number;
    from: 'conversations' | 'rooms';
    to: 'conversations' | 'rooms';
  } | null>(null);
  effect(() => {
    const next = workspaceMode();
    if (next !== lastWorkspaceMode) {
      const from = lastWorkspaceMode;
      lastWorkspaceMode = next;
      if (untracked(modeSwitchVisible) && !untracked(reduceMotion)) {
        modeSlide.set({ seq: ++modeSlideSeq, from, to: next });
      } else {
        modeSlide.set(null);
      }
    }
  });
  effect(() => {
    if (!modeSwitchVisible() && untracked(modeSlide) !== null) {
      modeSlide.set(null);
    }
  });
  const handledModeSlideSeq: Record<'conversations' | 'rooms', number> = {
    conversations: 0,
    rooms: 0,
  };
  const makeModeSwitch = (surfaceMode: 'conversations' | 'rooms') => () => {
    const terminal = platform.idiom === 'terminal';
    if (terminal) {
      return (
        <ViewSegmentGroup accessibilityLabel={tr('Workspace mode')}>
          <Each of={['conversations', 'rooms'] as const} key={(mode) => mode}>
            {(mode) => (
              <ViewSegment
                label={mode() === 'rooms' ? tr('Rooms') : tr('Conversations')}
                selected={workspaceMode() === mode()}
                disabled={blocked()}
                onPress={() => void switchWorkspace(mode())}
                style={{
                  flex: 1,
                  height: isTouchIdiom() ? 32 : 26,
                  paddingHorizontal: 0,
                  alignItems: 'center',
                }}
                textStyle={{
                  fontSize: 13,
                  lineHeight: 16,
                  fontWeight: workspaceMode() === mode() ? fontWeights.medium : fontWeights.regular,
                }}
              />
            )}
          </Each>
        </ViewSegmentGroup>
      );
    }
    const targetIndex = surfaceMode === 'rooms' ? 1 : 0;
    const initialEvent = untracked(modeSlide);
    const startIndex =
      initialEvent &&
      initialEvent.to === surfaceMode &&
      initialEvent.seq !== handledModeSlideSeq[surfaceMode] &&
      !untracked(reduceMotion)
        ? initialEvent.from === 'rooms'
          ? 1
          : 0
        : targetIndex;
    const trackWidth = signal(0);
    const slide = createAnimatedValue(startIndex);
    cleanup(() => slide.stop());
    effect(() => {
      const active = workspaceMode() === surfaceMode && modeSwitchVisible();
      const event = modeSlide();
      const width = trackWidth();
      if (!active) {
        slide.stop();
        return;
      }
      if (
        event &&
        event.to === surfaceMode &&
        event.seq !== handledModeSlideSeq[surfaceMode] &&
        width > 6
      ) {
        handledModeSlideSeq[surfaceMode] = event.seq;
        slide.stop();
        if (reduceMotion()) {
          slide.set(targetIndex);
          return;
        }
        slide.set(event.from === 'rooms' ? 1 : 0);
        void slide.timing(targetIndex, {
          duration: motion.slide,
          easing: Easing.bezier(...motion.easeCurve),
        });
      } else if (!event || event.to !== surfaceMode) {
        slide.set(targetIndex);
      }
    });
    const rtl = isRtlLayout();
    return (
      <Tabs
        orientation="horizontal"
        accessibilityLabel={tr('Workspace mode')}
        onLayout={({ bounds }) => {
          if (bounds.size.width > 0) trackWidth.set(bounds.size.width);
        }}
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 2,
          padding: 2,
          borderRadius: controlWellRadius(radius(PILL), 2),
          backgroundColor: ink(0.055),
        }}
      >
        <If when={trackWidth() > 6}>
          <View
            accessibilityElementsHidden
            style={[
              {
                position: 'absolute',
                top: 2,
                bottom: 2,
                ...(rtl ? { right: 2 } : { left: 2 }),
                width: (trackWidth() - 6) / 2,
                ...segmentedThumbStyle(),
                borderRadius: radius(PILL),
                transform: [{ translateX: slide.mul(((trackWidth() - 2) / 2) * (rtl ? -1 : 1)) }],
              },
              { pointerEvents: 'none' },
            ]}
          />
        </If>
        <Each of={['conversations', 'rooms'] as const} key={(mode) => mode}>
          {(mode) => (
            <ViewSegment
              label={mode() === 'rooms' ? tr('Rooms') : tr('Conversations')}
              selected={workspaceMode() === mode()}
              disabled={blocked()}
              onPress={() => void switchWorkspace(mode())}
              style={{
                flex: 1,
                height: isTouchIdiom() ? 32 : 26,
                paddingHorizontal: 0,
                alignItems: 'center',
                ...(trackWidth() <= 6 && workspaceMode() === mode() ? segmentedThumbStyle() : {}),
              }}
              textStyle={{
                fontSize: 13,
                lineHeight: 16,
                fontWeight: workspaceMode() === mode() ? fontWeights.medium : fontWeights.regular,
                transform: [{ translateY: -0.5 }],
              }}
            />
          )}
        </Each>
      </Tabs>
    );
  };
  const modeSwitch = makeModeSwitch('conversations');
  const roomsModeSwitchBar = makeModeSwitch('rooms');

  function openBeside(id: string) {
    if (!alive || blocked()) return;
    if (id === selected()) {
      void revealPrimaryConversation();
      return;
    }
    if (sideFor(id) || sideCard()?.pane()?.id() === id) {
      revealExistingSide(id);
      return;
    }
    if (assistant()?.id() === id) {
      void closeLauncher().then((closed) => {
        if (closed) openBeside(id);
      });
      return;
    }
    const room = sideRoom();
    if (room === 0) return;
    const open = sides();
    if (open.length < room) sides.set([...open, createSide(id)]);
    else void openSide(open[Math.max(room - 1, preferredSide())]!, id);
  }
  function sideShell(pane: SidePane): ConversationShell {
    return {
      sessionId: pane.id,
      roomDirectory,
      visible: () => shell.visible() && sideVisible(sides().indexOf(pane)),
      paneVisible: () => conversationPaneVisible() && sideVisible(sides().indexOf(pane)),
      blocked,
      connectionLost: () => runtime.updateError() !== null && !appUpdater.isInstalling(),
      openSession: (id) => openSide(pane, id),
      openSettings: shell.openSettings,
      sidebarShown: () => true,
      sidebarDocked: () => true,
      previewDocked: () => {
        const index = sides().indexOf(pane);
        return (
          (previewShown() && canDockPreview()) ||
          (index >= 0 && index + 1 < Math.min(conversationLayout().slots, sides().length))
        );
      },
      showSidebar() {},
      hideSidebar() {},
      dismissRoute: shell.dismissRoute,
      closePane() {
        void openSide(pane, null);
      },
      flushSessionDraft,
      sessionRemoved,
      sessionChanged,
    };
  }
  function assistantShell(pane: SidePane): ConversationShell {
    return {
      ...sideShell(pane),
      visible: () => true,
      paneVisible: () => true,
      previewDocked: () => false,
      async openSession(id) {
        if (id === pane.id()) return true;
        if (!(await closeLauncher())) return false;
        return id === null || showSession(id);
      },
      openSettings(model, page) {
        void closeLauncher().then((closed) => {
          if (!closed) return;
          shell.openSettings(model, page);
          mainWindow?.focus();
        });
      },
      dismissRoute: () => false,
      closePane() {
        void closeLauncher();
      },
    };
  }
  const openAssistant = (id: string, message?: string): boolean => {
    // Navigation or dismissal may have won while the launcher was preparing the draft.
    if (!alive || blocked() || !launcherOpened() || id === selected() || sideFor(id)) return false;
    assistant.set(
      createSide(id, assistantShell, message, {
        expand: () => void expandAssistant(),
        close: () => void closeLauncher(),
      }),
    );
    return true;
  };
  const expandAssistant = async () => {
    const id = assistant()?.id();
    if (id !== undefined && (await closeLauncher())) await showSession(id);
  };
  const openRoomsOn = (rootId: string) => {
    if (!alive || blocked()) return;
    void openScoped({ rootId, sessionId: lastRoomId(rootId), kind: 'room' });
  };
  const openRemoteRooms = (root: RootInfo) => openRoomsOn(root.rootId);
  const roomsModeSwitch = () => (
    <View style={{ gap: 8 }}>
      {roomsModeSwitchBar()}
      <If when={hasMultiComputer()}>
        <ComputerSwitcher
          title={tr('Rooms')}
          testID="rooms-computer-switcher"
          roots={() =>
            roots().filter((root) => !root.connected || root.endpoints.includes('agent'))
          }
          wslEnvs={wslEnvs}
          activeRootId={rootId}
          activatingDistro={() => activatingFor('rooms')}
          onSelectRoot={openRoomsOn}
          onActivateWsl={(distro) => void activateWslFor('rooms', distro)}
        />
      </If>
    </View>
  );
  const targetCreating = () => {
    const root = target();
    return creating() || (root !== undefined && !canWrite(root));
  };
  const automationsForCurrentRoot = () =>
    pendingAutomations()?.rootId === rootId() ||
    (activeViewOwner()?.rootId === rootId() && Boolean(session()?.automationsOpen?.()));
  const draftForCurrentRoot = () =>
    pendingDraft()?.rootId === rootId() ||
    hasStashedPendingDraft(rootId()) ||
    (activeViewOwner()?.rootId === rootId() && Boolean(session()?.draftOpen?.()));
  const showEmptyRoot = () =>
    selected() === null && !isLocal() && !automationsForCurrentRoot() && !draftForCurrentRoot();
  const fallbackSidebarVisible = () =>
    conversationSidebarDocked() || (isCompactViewport() && sidebarExpanded());
  const toggleFallbackSidebar = () => {
    if (blocked()) return;
    sidebarHover?.close();
    setSidebarExpanded(!sidebarExpanded());
  };
  const withFallbackHeader = (content: JSX.Element, title?: string) => (
    <View style={{ flex: 1, minHeight: 0 }}>
      <If when={terminal ? !conversationSidebarDocked() : Boolean(title)}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            height: 44,
            paddingLeft: 8,
            paddingRight: 8,
            ...headerInsets(!conversationSidebarDocked(), !shell.previewDocked(), 8),
            flexShrink: 0,
          }}
        >
          <If when={terminal}>
            <SidebarToggle
              expanded={fallbackSidebarVisible()}
              toggle={toggleFallbackSidebar}
              hover={sidebarHover?.hover}
            />
          </If>
          <If when={Boolean(title)}>
            <Text
              style={[
                { color: C.text, flex: 1, minWidth: 0, fontWeight: fontWeights.semibold },
                { numberOfLines: 1, textOverflow: 'ellipsis' },
              ]}
            >
              {title}
            </Text>
          </If>
        </View>
      </If>
      <View style={{ flex: 1, minHeight: 0 }}>{content}</View>
    </View>
  );
  const emptyRootView = () =>
    withFallbackHeader(
      <RootEmptyState
        root={target() ?? currentRoot()}
        checkout={checkout()}
        creating={targetCreating()}
        retryCreation={retryCreation()}
        newConversation={newScoped}
        openRooms={openRemoteRooms}
      />,
      (target() ?? currentRoot())?.name,
    );
  const fleetMarkingRead = signal(false);
  const resolveHost = async (targetRootId: string) => {
    if (platform.os !== 'web' && targetRootId === localRootId) return appHost;
    const scoped = await scopeRoot(targetRootId);
    return createHost(scoped as unknown as typeof uiHost);
  };
  const searchConversations = () => {
    const active = session();
    const route = resolveSidebarSearch(computerTarget(), Boolean(active?.searchConversations));
    switch (route.kind) {
      case 'session':
        return active!.searchConversations!();
      case 'shell':
        return shellSearch.set(route.rootId);
      case 'mirror':
        return serverSearch.set(true);
      case 'unavailable':
        return reportRoots(new UiError('The computer is unavailable.'));
    }
  };
  const fleet: WorkspaceBrowserFleet = {
    localRootId: platform.os === 'web' ? null : localRootId,
    activeRootId: rootId,
    roots,
    wslEnvs,
    selectedRef: scopedSelection,
    catalog: rootCatalog,
    computerFilter,
    setComputerFilter: (next) => {
      computerFilter.set(next);
      if (next !== null) chooseTarget(next);
    },
    openSession: (ref) => {
      if (isCompactViewport()) setSidebarExpanded(false);
      void openScoped(ref);
    },
    newConversationOn: (targetId, nextCheckout) => {
      if (isCompactViewport()) setSidebarExpanded(false);
      newConversationOn(targetId, nextCheckout);
    },
    newConversationMulti: () => {
      if (isCompactViewport()) setSidebarExpanded(false);
      newConversationMulti();
    },
    activateWsl: (distro) => {
      void selectWslEnvironment(distro);
    },
    ...(platform.os === 'web' ? {} : { connectComputer: showConnect }),
    openRemoteSettings: () => {
      const webHost = nativeHost as { openServerConsole?: () => boolean };
      if (webHost.openServerConsole?.()) return;
      openSettingsFor(
        platform.os === 'web' ? defaultSettingsRootId('remote-access') : localRootId,
        undefined,
        'remote-access',
      );
    },
    openSettingsOn: (root, page) => {
      if (isCompactViewport()) setSidebarExpanded(false);
      openSettingsFor(root.rootId, undefined, page);
    },
    openRoomsOn: openRemoteRooms,
    openBakaOn,
    activateWslForBaka: (distro) => void activateWslFor('baka', distro),
    activatingBakaWsl: () => activatingFor('baka'),
    openAutomationsOn,
    activateWslForAutomations: (distro) => void activateWslFor('automations', distro),
    activatingAutomationsWsl: () => activatingFor('automations'),
    automationsActive: () =>
      workspaceMode() === 'conversations' &&
      !settingsOpened() &&
      (pendingAutomations() !== null || Boolean(session()?.automationsOpen?.())),
    openOfflineMirror: (root) => {
      chooseTarget(root.rootId);
      const generation = ++navigationGeneration;
      void switchSelection(
        { rootId: root.rootId, sessionId: null, kind: 'agent' },
        () => alive && !blocked() && navigationGeneration === generation,
      );
    },
    recall: {
      search: searchConversations,
      resolveHost,
      open: openScoped,
      takeAnchor(root, id) {
        const anchor = pendingRecall();
        if (!anchor || rootId() !== root || selected() !== id) return;
        pendingRecall.set(undefined);
        return anchor;
      },
    },
    searchAcrossComputers: () => serverSearch.set(true),
    async confirmRemoteSessionRemoval(ref, current) {
      if (ref.rootId !== rootId()) return true;
      const stage = preview();
      const generation = navigationGeneration;
      const valid = () =>
        alive &&
        current() &&
        !blocked() &&
        navigationGeneration === generation &&
        rootId() === ref.rootId &&
        preview() === stage;
      if (!(await flushSessionDraft(ref.sessionId)))
        throw new UiError(
          'The draft is not ready to save. Return to the conversation before deleting it.',
        );
      if (!valid()) return false;
      if (stage?.confirmLeaveSession && !(await stage.confirmLeaveSession(ref.sessionId, valid)))
        return false;
      return valid();
    },
    onRemoteSessionRemoved: (ref) => {
      if (selection().rootId === ref.rootId && selection().sessionId === ref.sessionId) {
        const generation = ++navigationGeneration;
        void switchSelection(
          { rootId: ref.rootId, sessionId: null, kind: 'agent' },
          () => alive && !blocked() && navigationGeneration === generation,
        );
      } else if (ref.rootId === rootId()) {
        void sessionRemoved(ref.sessionId).catch(reportRoots);
      }
    },
    markingRead: () => fleetMarkingRead(),
    markReadTargets: async (targets, options) => {
      if (!alive || fleetMarkingRead()) return;
      const expandRoots = options?.expandUnreadRoots ?? [];
      if (targets.length === 0 && expandRoots.length === 0) return;
      fleetMarkingRead.set(true);
      const expandSet = new Set(expandRoots);
      const merged: FleetMarkReadTarget[] = targets.filter((t) => !expandSet.has(t.rootId));
      let expandError: unknown = null;
      for (const targetRootId of expandRoots) {
        if (!alive) break;
        const cachedBaka = rootCatalog.bakaStates().get(targetRootId);
        let bakaId = cachedBaka?.sessionId ?? null;
        let bakaUnread = Boolean(cachedBaka?.unread);
        let bakaThrough = cachedBaka?.unreadThrough ?? null;
        if (!cachedBaka?.ready) {
          try {
            const head = await rootClient(targetRootId).query('agent', 'bakaOutbox', { limit: 0 });
            if (!alive) break;
            bakaId = head.isBaka ? (head.sessionId ?? null) : null;
            bakaUnread = Boolean(head.isBaka && bakaId && head.through > head.readThrough);
            bakaThrough = bakaUnread ? head.through : null;
          } catch (reason) {
            if (expandError === null) expandError = reason;
            continue;
          }
        }
        try {
          let after: string | null = null;
          let revision: string | undefined;
          const seenCursors = new Set<string>();
          const seenSessionIds = new Set<string>();
          const rootTargets: FleetMarkReadTarget[] = [];
          let bakaRowUnread = false;
          for (;;) {
            const page: import('./host').Output<'agent', 'list'> = await rootClient(
              targetRootId,
            ).query('agent', 'list', {
              kind: 'agent' as const,
              filter: 'active_or_unread' as const,
              rootsOnly: false,
              includeArchived: false,
              scope: { kind: 'all' as const },
              position: after
                ? { kind: 'after' as const, cursor: after, revision }
                : { kind: 'start' as const },
            });
            if (!alive) break;
            if (revision === undefined) revision = page.revision;
            const eligible = collectUnread(page.sessions, {
              isBaka: false,
              sessionId: bakaId,
              through: 0,
              readThrough: 0,
            }).sessions;
            for (const session of eligible) {
              if (!session.tailMessageId || seenSessionIds.has(session.id)) continue;
              seenSessionIds.add(session.id);
              rootTargets.push({ kind: 'session', rootId: targetRootId, sessionId: session.id });
            }
            if (
              bakaId &&
              bakaUnread &&
              !bakaRowUnread &&
              page.sessions.some(
                (s) => s.id === bakaId && !s.archived && s.hasUnread && s.tailMessageId,
              )
            ) {
              bakaRowUnread = true;
            }
            if (!page.after || seenCursors.has(page.after)) break;
            seenCursors.add(page.after);
            after = page.after;
          }
          if (bakaId && bakaUnread && bakaThrough != null) {
            rootTargets.push({
              kind: 'baka',
              rootId: targetRootId,
              sessionId: bakaId,
              through: bakaThrough,
              markSessionRead: bakaRowUnread,
            });
          }
          merged.push(...rootTargets);
        } catch (reason) {
          const text = reason instanceof Error ? reason.message : String(reason);
          if (text.includes('active_or_unread')) {
            merged.push(...targets.filter((t) => t.rootId === targetRootId));
          } else if (expandError === null) {
            expandError = reason;
          }
        }
      }
      const markSession = async (targetRootId: string, sessionId: string) => {
        const reply = await mutateRoot(rootWrite(targetRootId, 'markRead', { sessionId }));
        if (reply.kind === 'rejected') throw new Error(reply.error);
        if (reply.value.kind === 'rejected') {
          throw new UiError('Read confirmation rejected: {reason}', {
            reason: reply.value.reason,
          });
        }
      };
      const tasks: Array<() => Promise<void>> = [];
      for (const target of merged) {
        if (target.kind === 'session') {
          tasks.push(() => markSession(target.rootId, target.sessionId));
        } else {
          tasks.push(async () => {
            const reply = await mutateRoot(
              rootWrite(target.rootId, 'markBakaRead', {
                sessionId: target.sessionId,
                through: target.through,
              }),
            );
            if (reply.kind === 'rejected') throw new Error(reply.error);
          });
          if (target.markSessionRead) {
            tasks.push(() => markSession(target.rootId, target.sessionId));
          }
        }
      }
      const runError = await runWithConcurrency(tasks, 4, () => alive);
      const firstError = expandError ?? runError;
      if (!alive) return;
      fleetMarkingRead.set(false);
      if (firstError !== null) {
        toast.show({
          id: 'workbench.mark-read-error',
          tone: 'danger',
          message: renderText(errorText(firstError, 'Could not mark conversations as read.')),
        });
      }
    },
  };
  const localNavShell: ConversationShell = {
    ...shell,
    fleet,
    sessionId: () => (isLocal() ? selected() : null),
    connectionLost: () => runtime.updateError() !== null && !appUpdater.isInstalling(),
    openSession: (id) => openSessionOn(localRootId, id),
    get openBeside() {
      return isLocal() && sideRoom() > 0 ? openBeside : undefined;
    },
    besideSessionIds: () => (isLocal() ? besideSessionIds() : []),
    ...(platform.idiom === 'terminal'
      ? {}
      : {
          askBeside,
          openSideQuestion: (sessionId, parent) =>
            isLocal() ? openSideQuestion(sessionId, parent) : openSessionOn(localRootId, sessionId),
          sideQuestionId: () => (isLocal() ? (sideCard()?.pane()?.id() ?? null) : null),
          pendingSideQuotes: () => (isLocal() ? pendingSideQuotes() : []),
        }),
  };
  const webEmptyFilter = signal<'all' | 'archived' | 'needs_you'>('all');
  const webEmptyBrowsing = {
    scope: () => ({ kind: 'all' as const }),
    filter: webEmptyFilter,
    sessions: () => [],
    groupedSessions: () => [],
    needsYouCount: () => 0,
    projects: () => [],
    sessionGroups: () => [],
    sessionGroupsLoaded: () => true,
    sessionGroupsError: () => '',
    hasMore: () => false,
    loading: () => rootCatalog.merged().loading,
    error: () => '',
    projectError: () => '',
    setScope: () => {},
    setFilter: (next: 'all' | 'archived' | 'needs_you') => webEmptyFilter.set(next),
    acquireGroupedSessions: () => () => {},
    loadMore: async () => 'complete' as const,
    refresh: async () => rootCatalog.refresh(),
  };
  const renderWebFallbackSidebar = () => (
    <HostProvider value={appHost}>
      <WorkspaceBrowser
        docked={conversationSidebarDocked}
        visible={shell.visible}
        connectionLost={() => false}
        browsing={webEmptyBrowsing}
        selected={() => null}
        switching={blocked}
        focusRequest={() => false}
        focusHandled={() => {}}
        attach={() => {}}
        close={shell.hideSidebar}
        collapse={shell.hideSidebar}
        selectSession={async () => false}
        create={async () => {}}
        newConversation={() => newConversationMulti()}
        settings={() => fleet.openRemoteSettings()}
        search={searchConversations}
        changeSession={async () => {}}
        fleet={fleet}
      />
    </HostProvider>
  );
  cleanup(
    props.saveWith(async () => {
      if (workspaceMode() === 'rooms') await roomWorkspace()?.flush();
      return {
        selection: selection(),
        computerFilter: computerFilter(),
        activeWslDistro: activeWslDistro(),
        targetRootId: targetRootId(),
        sideSessionIds: besides(),
        ...(terminal && { terminalSidebar: terminalSidebar() }),
        sidebarWidth: sidebarWidth(),
        settings: !settingsOpened()
          ? null
          : settingsHandle() !== null
            ? { rootId: settingsRootId() }
            : { model: settingsModel(), page: settingsPage(), rootId: settingsRootId() },
      };
    }),
  );
  return (
    <View
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: platform.idiom === 'terminal' ? C.background : C.chrome,
      }}
    >
      <If when={!terminal && (topChromeBar || !settingsOpened())}>
        <WorkbenchTitleBar
          showToggle={!settingsOpened()}
          buttonRef={(node) => {
            sidebarButton = node;
          }}
          expanded={isCompactViewport() ? menuOpen() : topChromeSidebar.shown()}
          toggle={toggleSidebar}
          hover={sidebarHover ? topChromeSidebar.hover : undefined}
        >
          <If when={settingsOpened() && showSettingsComputerSwitcher()}>
            <SettingsComputerSwitcher
              roots={roots}
              wslEnvs={wslEnvs}
              activeRootId={activeSettingsRootId}
              activatingDistro={settingsActivatingWsl}
              onSelectRoot={switchSettingsComputer}
              onActivateWsl={activateWslForSettings}
            />
          </If>
        </WorkbenchTitleBar>
      </If>
      <If when={ownTitleBar}>
        <QuickLauncher
          quick={props.quick}
          openSystemPermissions={() => {
            shell.openSettings(undefined, 'system-permissions');
            mainWindow?.focus();
          }}
          currentSession={() => (isLocal() ? selected() : null)}
          openMainSession={async (id) => {
            if (!(await closeLauncher())) return false;
            return showSession(id);
          }}
          openMainStageUri={async (uri) => {
            if (!(await closeLauncher())) return false;
            return openMainStageUri(uri, { scope: 'local' });
          }}
          prepareUsage={ensureLegacyNotesMigrated}
          vacate={vacate}
          open={openAssistant}
          opened={launcherOpened}
          conversing={() => assistant() !== null}
          conversation={() => assistant()!.render()}
          close={closeLauncher}
          closed={launcherClosed}
          registerTrayLauncher={(controls) => {
            trayLauncherControls = controls;
            return () => {
              if (trayLauncherControls === controls) trayLauncherControls = null;
            };
          }}
        />
      </If>
      <WorkspaceSurface visible={() => !settingsOpened() && workspaceMode() === 'conversations'}>
        <Workbench
          sidebarHover={sidebarHover}
          expanded={sidebarExpanded}
          sidebarWidth={sidebarWidth}
          setSidebarWidth={sidebarWidth.set}
          visible={shell.visible}
          closeDrawer={() => setSidebarExpanded(false)}
          closeSide={(index) => {
            void openSide(sides()[index]!, null);
          }}
          previewShown={previewShown}
          previewFullscreen={previewFullscreen}
          togglePreviewFullscreen={() => {
            const current = preview();
            if (current?.setFullscreen) current.setFullscreen(!(current.fullscreen?.() ?? false));
          }}
          floatingComposer={() => (session()?.floatingComposer?.() as JSX.Element | null) ?? null}
          previewDialog={previewDialog}
          closePreview={closePreview}
          sides={sides}
          preferredSide={preferredSide}
          card={() => (workspaceMode() === 'conversations' ? sideCard() : null)}
          navigation={(peek) => (
            <View style={{ flex: 1, minHeight: 0 }}>
              <If
                when={platform.os === 'web'}
                else={
                  <LoadingReveal
                    loading={!runtime.ready()}
                    fallback={<SidebarListSkeleton delay={0} />}
                  >
                    {runtime.renderView(
                      configuration.navigation,
                      conversationNavigationView,
                      {
                        shell: localNavShell,
                        openRooms: () => void switchWorkspace('rooms'),
                        modeSwitch,
                        fleet,
                        get pinSidebar() {
                          return peek() ? shell.showSidebar : undefined;
                        },
                      },
                      { loading: () => <SidebarListSkeleton /> },
                    )}
                  </LoadingReveal>
                }
              >
                <If when={activeViewOwner() !== null} else={renderWebFallbackSidebar()}>
                  <Each
                    of={activeViewOwner() ? [activeViewOwner()!] : []}
                    key={(owner) => owner.key}
                  >
                    {(owner) =>
                      owner().runtime.renderView(
                        configuration.navigation,
                        conversationNavigationView,
                        {
                          shell,
                          openRooms: () => void switchWorkspace('rooms'),
                          modeSwitch,
                          fleet,
                          get pinSidebar() {
                            return peek() ? shell.showSidebar : undefined;
                          },
                        },
                        { loading: () => renderWebFallbackSidebar() },
                      )
                    }
                  </Each>
                </If>
              </If>
            </View>
          )}
          preview={(docked) => (
            <Each of={activeViewOwner() ? [activeViewOwner()!] : []} key={(owner) => owner.key}>
              {(owner) => {
                const isLocalOwner = owner().key === 'local' && platform.os !== 'web';
                return owner().runtime.renderView(configuration.preview, conversationPreviewView, {
                  shell: isLocalOwner ? localNavShell : shell,
                  surface: 'pane' as const,
                  get docked() {
                    return docked();
                  },
                  attach(handle) {
                    if (preview() !== handle) preview.set(handle);
                  },
                });
              }}
            </Each>
          )}
        >
          <If when={currentReconnectingLive()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                paddingHorizontal: 12,
                paddingVertical: 6,
                backgroundColor: C.raised,
                borderBottomWidth: 1,
                borderBottomColor: C.lineSoft,
              }}
            >
              <Text style={{ fontSize: fontSizes.small, color: C.warning }}>
                {tr('Reconnecting…')}
              </Text>
            </View>
          </If>
          <If
            when={activatingWsl() !== null}
            else={
              <If
                when={!isLocal() && !currentRoot()?.connected && !currentReconnectingLive()}
                else={
                  <If
                    when={showEmptyRoot()}
                    else={
                      <If
                        when={activeViewOwner() !== null}
                        else={
                          selected() !== null ||
                          isLocal() ||
                          automationsForCurrentRoot() ||
                          draftForCurrentRoot()
                            ? withFallbackHeader(<ConversationSkeleton />)
                            : emptyRootView()
                        }
                      >
                        <Each
                          of={activeViewOwner() ? [activeViewOwner()!] : []}
                          key={(owner) => owner.key}
                        >
                          {(owner) => {
                            const isLocalOwner = owner().key === 'local' && platform.os !== 'web';
                            let attached: ConversationSessionHandle | null = null;
                            cleanup(() => {
                              if (attached && session() === attached) session.set(null);
                            });
                            return owner().runtime.renderView(
                              configuration.session,
                              conversationSessionView,
                              {
                                shell: isLocalOwner ? localNavShell : shell,
                                attach(handle) {
                                  attached = handle;
                                  session.set(handle);
                                },
                              },
                              { loading: () => withFallbackHeader(<ConversationSkeleton />) },
                            );
                          }}
                        </Each>
                      </If>
                    }
                  >
                    {emptyRootView()}
                  </If>
                }
              >
                <If
                  when={currentOfflineWslDistro() !== null}
                  else={withFallbackHeader(
                    <MirrorBrowser
                      root={currentRoot()}
                      selection={scopedSelection}
                      open={openScoped}
                      local={() => void showLocal()}
                    />,
                    currentRoot()?.name,
                  )}
                >
                  <WslActivationPanel
                    distro={currentOfflineWslDistro()!}
                    environment={() =>
                      wslEnvs().find((e) => e.distro === currentOfflineWslDistro())
                    }
                    error={() =>
                      currentRoot()?.lastError ??
                      wslEnvs().find((e) => e.distro === currentOfflineWslDistro())?.lastError ??
                      tr('Offline')
                    }
                    retry={() => {
                      const distro = currentOfflineWslDistro();
                      if (distro) void selectWslEnvironment(distro);
                    }}
                    backToWindows={selectWindowsEnvironment}
                  />
                </If>
              </If>
            }
          >
            <WslActivationPanel
              distro={activatingWsl()!.distro}
              environment={() => wslEnvs().find((e) => e.distro === activatingWsl()?.distro)}
              error={wslError}
              retry={() => {
                const pending = activatingWsl();
                if (pending) {
                  void selectWslEnvironment(pending.distro, {
                    overrideRoot: pending.overrideRoot,
                  });
                }
              }}
              backToWindows={selectWindowsEnvironment}
            />
          </If>
        </Workbench>
      </WorkspaceSurface>
      <If when={roomsRoot() === rootId()}>
        <WorkspaceSurface visible={() => !settingsOpened() && workspaceMode() === 'rooms'}>
          <If when={currentReconnectingLive()}>
            <View
              style={{
                flexDirection: 'row',
                alignItems: 'center',
                justifyContent: 'center',
                paddingHorizontal: 12,
                paddingVertical: 6,
                backgroundColor: C.raised,
                borderBottomWidth: 1,
                borderBottomColor: C.lineSoft,
              }}
            >
              <Text style={{ fontSize: fontSizes.small, color: C.warning }}>
                {tr('Reconnecting…')}
              </Text>
            </View>
          </If>
          <If
            when={!isLocal() && !currentRoot()?.connected && !currentReconnectingLive()}
            else={
              <If when={activeViewOwner() !== null} else={<ConversationSkeleton />}>
                <Each of={activeViewOwner() ? [activeViewOwner()!] : []} key={(owner) => owner.key}>
                  {(entry) => {
                    const owner = entry().runtime;
                    const root = entry().rootId;
                    let attached: RoomWorkspaceHandle | null = null;
                    cleanup(() => {
                      if (attached && roomWorkspace() === attached) roomWorkspace.set(null);
                    });
                    const current = () => {
                      const route = selection();
                      return route.kind === 'room' && route.rootId === root ? route : null;
                    };
                    return owner.renderView(
                      configuration.rooms,
                      roomWorkspaceView,
                      {
                        directory: roomDirectory,
                        sessionId: () => (current() ? current()!.sessionId : lastRoomId(root)),
                        selectRoom: (id) => {
                          const route = current();
                          if (!alive || !route || viewRuntime() !== owner) return false;
                          setSelection({ ...route, sessionId: id });
                          return true;
                        },
                        agentSessionId: () => lastAgent()?.sessionId ?? null,
                        active: () => workspaceMode() === 'rooms',
                        visible: () => !settingsOpened() && workspaceMode() === 'rooms',
                        blocked,
                        sidebarExpanded,
                        setSidebarExpanded,
                        sidebarWidth,
                        setSidebarWidth: sidebarWidth.set,
                        openSession: (id) => void openSession(id),
                        openSettings: (model, page) => shell.openSettings(model, page),
                        modeSwitch: roomsModeSwitch,
                        flushSessionDraft,
                        sessionRemoved,
                        sessionChanged,
                        attach(handle) {
                          attached = handle;
                          roomWorkspace.set(handle);
                        },
                      },
                      { loading: () => <ConversationSkeleton /> },
                    );
                  }}
                </Each>
              </If>
            }
          >
            {roomsModeSwitch()}
            <MirrorBrowser
              root={currentRoot()}
              selection={scopedSelection}
              open={openScoped}
              local={() => void showLocal()}
            />
          </If>
        </WorkspaceSurface>
      </If>
      <If when={settingsMounted()}>
        <WorkspaceSurface visible={settingsOpened}>
          <If when={!topChromeBar && showSettingsComputerSwitcher()}>
            <View
              desktop={inlineTitleBar ? windowDrag : undefined}
              style={{
                height: inlineTitleBar ? TITLE_BAR_HEIGHT : 38,
                flexShrink: 0,
                flexDirection: 'row',
                alignItems: 'center',
                gap: 8,
                paddingLeft: inlineTitleBar ? controlsLeft(true) : 12,
                paddingRight: 12,
                backgroundColor: platform.idiom === 'terminal' ? C.background : C.chrome,
                borderBottomWidth: lineWidth(),
                borderBottomColor: C.lineSoft,
              }}
            >
              <SettingsComputerSwitcher
                roots={roots}
                wslEnvs={wslEnvs}
                activeRootId={activeSettingsRootId}
                activatingDistro={settingsActivatingWsl}
                onSelectRoot={switchSettingsComputer}
                onActivateWsl={activateWslForSettings}
              />
            </View>
          </If>
          <View style={{ flex: 1, minHeight: 0 }}>
            <If
              when={settingsOwner() !== null}
              else={
                <View
                  style={{
                    flex: 1,
                    minHeight: 0,
                    backgroundColor: platform.idiom === 'terminal' ? C.background : C.chrome,
                  }}
                >
                  <View
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      paddingHorizontal: platform.idiom === 'terminal' ? 8 : 16,
                      paddingTop:
                        platform.idiom === 'terminal'
                          ? 0
                          : topChromeBar
                            ? 0
                            : showSettingsComputerSwitcher()
                              ? 8
                              : inlineTitleBar
                                ? TITLE_BAR_HEIGHT
                                : panelTopInset(),
                    }}
                  >
                    <Button
                      surface="subtle"
                      accessibilityLabel={tr('Back to app')}
                      onPress={closeSettings}
                      style={{
                        ...controlStyle(),
                        ...(platform.idiom === 'terminal'
                          ? {
                              minHeight: 16,
                              paddingHorizontal: 8,
                              paddingVertical: 0,
                              borderRadius: 0,
                            }
                          : {
                              minHeight: sidebarRowHeight(),
                              height: sidebarRowHeight(),
                              paddingHorizontal: 8,
                              paddingVertical: 0,
                              borderRadius: radius(CONTROL_RADIUS),
                            }),
                        flexDirection: 'row',
                        alignItems: 'center',
                        gap: 8,
                      }}
                    >
                      <Icon name="back" size={sidebarIconSize()} color={C.secondary} />
                      <Text style={{ ...sidebarLabelStyle, color: C.secondary }}>
                        {tr('Back to app')}
                      </Text>
                    </Button>
                  </View>
                  <If
                    when={
                      settingsPendingError() == null &&
                      (settingsActivatingWsl() !== null ||
                        (platform.os !== 'web' && activeSettingsRootId() === localRootId) ||
                        Boolean(activeSettingsRoot()?.connected))
                    }
                    else={
                      <View
                        style={{
                          flex: 1,
                          alignItems: 'center',
                          justifyContent: 'center',
                          gap: 8,
                          padding: 24,
                        }}
                      >
                        <Text
                          style={{
                            fontSize: fontSizes.body,
                            fontWeight: fontWeights.medium,
                            color: C.text,
                          }}
                        >
                          {(() => {
                            const target = activeSettingsRoot();
                            return target
                              ? target.kind === 'local'
                                ? tr('This computer')
                                : target.name
                              : tr('Settings');
                          })()}
                        </Text>
                        <Text style={{ ...menuDetailTextStyle, color: C.muted }}>
                          {(() => {
                            const err = settingsPendingError();
                            if (err != null) {
                              return renderText(
                                errorText(err, 'Could not connect to the computer.'),
                              );
                            }
                            const target = activeSettingsRoot();
                            return target?.state === 'reconnecting'
                              ? tr('Reconnecting…')
                              : target?.connecting
                                ? tr('Connecting…')
                                : tr('Offline');
                          })()}
                        </Text>
                        <If when={settingsPendingError() != null}>
                          <Button
                            accessibilityLabel={tr('Retry')}
                            onPress={() => settingsPendingRuntime()?.retryUpdates()}
                            style={controlStyle()}
                            hoverStyle={controlHoverStyle()}
                            focusStyle={quietFocusStyle()}
                            activeStyle={quietActiveStyle()}
                          >
                            <Text style={{ ...bodyTextStyle, color: C.accentText }}>
                              {tr('Retry')}
                            </Text>
                          </Button>
                        </If>
                      </View>
                    }
                  >
                    <SettingsSkeleton />
                  </If>
                </View>
              }
            >
              <Each of={settingsOwner() ? [settingsOwner()!] : []} key={(item) => item.key}>
                {(item) => {
                  const ownerRuntime = item().runtime;
                  const ownerScope = item().scope;
                  return ownerRuntime.renderView(
                    configuration.settings,
                    settingsViewContract,
                    {
                      opened: settingsOpened,
                      navigation: settingsNavigation,
                      close: closeSettings,
                      sidebarWidth,
                      topChrome: () => !topChromeBar && showSettingsComputerSwitcher(),
                      isLocalTarget: () => ownerScope === 'local',
                      attach: (handle) => {
                        settingsHandle.set(handle);
                        return () => {
                          if (settingsHandle() === handle) settingsHandle.set(null);
                        };
                      },
                      openSession: (sessionId: string) => {
                        if (!sessionId.trim() || !alive || blocked()) return Promise.resolve(false);
                        const targetRoot = activeSettingsRootId() ?? localRootId;
                        if (!targetRoot) return Promise.resolve(false);
                        void rootCatalog.refresh();
                        return openSessionOn(targetRoot, sessionId, { kind: 'agent' });
                      },
                      ...(ownerScope === 'other'
                        ? {}
                        : {
                            openStageUri: (uri: string) => {
                              if (!uri.trim() || !alive || blocked()) return false;
                              const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):/.exec(uri.trim());
                              if (!match || !ownerRuntime.stageForScheme(match[1].toLowerCase())) {
                                return false;
                              }
                              void openMainStageUri(uri, { scope: ownerScope });
                              return true;
                            },
                          }),
                      get model() {
                        return settingsModel();
                      },
                      get page() {
                        return settingsPage();
                      },
                    },
                    { loading: () => <SettingsSkeleton /> },
                  );
                }}
              </Each>
            </If>
          </View>
        </WorkspaceSurface>
      </If>
      <If
        when={
          platform.idiom === 'terminal' &&
          runtime.updateError() !== null &&
          !appUpdater.isInstalling()
        }
      >
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
            paddingHorizontal: 16,
            paddingVertical: 4,
            backgroundColor: C.chrome,
          }}
        >
          <Text style={[{ ...bodyTextStyle, flex: 1, color: C.warning }, { userSelect: 'text' }]}>
            {tr('Connection interrupted. Reconnect to continue; your draft is kept.')}
            {connectionDetails() ? `\n${connectionDiagnostic()}` : ''}
          </Text>
          <Button
            accessibilityLabel={tr('Details')}
            onPress={() => connectionDetails.set(!connectionDetails())}
            style={controlStyle()}
            hoverStyle={controlHoverStyle()}
            focusStyle={quietFocusStyle()}
            activeStyle={quietActiveStyle()}
          >
            <Text style={{ ...bodyTextStyle, color: C.secondary }}>{tr('Details')}</Text>
          </Button>
          <Button
            accessibilityLabel={tr('Retry')}
            onPress={runtime.retryUpdates}
            style={controlStyle()}
            hoverStyle={controlHoverStyle()}
            focusStyle={quietFocusStyle()}
            activeStyle={quietActiveStyle()}
          >
            <Text style={{ ...bodyTextStyle, color: C.accentText }}>{tr('Retry')}</Text>
          </Button>
        </View>
      </If>

      <Each of={roomWorkspace() ? [roomWorkspace()!] : []} key={(room) => room}>
        {(room) => room().overlays?.() as JSX.Element | null}
      </Each>
      <Each of={activeViewOwner() ? [activeViewOwner()!] : []} key={(owner) => owner.key}>
        {(owner) => {
          const isLocalOwner = owner().key === 'local' && platform.os !== 'web';
          let attached: ConversationPreviewHandle | null = null;
          cleanup(() => {
            if (attached && preview() === attached) preview.set(null);
          });
          return owner().runtime.renderView(
            configuration.preview,
            conversationPreviewView,
            {
              shell: isLocalOwner ? localNavShell : shell,
              surface: 'overlays' as const,
              docked: false,
              attach(handle) {
                attached = handle;
                if (preview() !== handle) preview.set(handle);
              },
            },
            { loading: false },
          );
        }}
      </Each>
      <Each
        of={mountedRemote() ? [mountedRemote()!] : []}
        key={(item) => `${item.rootId}:${item.admission}`}
      >
        {(item) => {
          const admission = item().admission;
          return (
            <ScopedUi
              rootId={item().rootId}
              attach={(id, active) => attachScopedUi(id, admission, active)}
              report={reportRoots}
            />
          );
        }}
      </Each>
      <Each
        of={settingsMountedRemote() ? [settingsMountedRemote()!] : []}
        key={(item) => `${item.rootId}:${item.admission}`}
      >
        {(item) => {
          const admission = item().admission;
          return (
            <ScopedUi
              rootId={item().rootId}
              attach={(id, active) => attachSettingsScopedUi(id, admission, active)}
              report={reportRoots}
            />
          );
        }}
      </Each>
      <If when={connection()}>
        <ConnectComputer
          sshAvailable={desktopAvailable && platform.idiom === 'desktop' && supportsSsh()}
          close={() => connection.set(false)}
          connect={async (input) => {
            if (input.method === 'ssh') {
              await connectSsh(input.input);
              if (alive) checkConnections();
              return;
            }
            const navigation = navigationGeneration;
            const root = await connectRoot(input.input);
            if (!alive) return;
            rootsRead++;
            void loadRootWrites(root, navigation, true);
            roots.update((current) => [
              ...current.filter(({ rootId }) => rootId !== root.rootId),
              root,
            ]);
            chooseTarget(root.rootId);
            checkConnections();
          }}
        />
      </If>

      <ModalDialog
        open={serverSearch()}
        size="form"
        height={600}
        dismissOnBackdrop
        onCancel={() => serverSearch.set(false)}
      >
        <DialogHeader
          title={tr('Search across computers')}
          trailing={<DialogClose onPress={() => serverSearch.set(false)} />}
        />
        <MirrorBrowser
          search
          embedded
          selection={() => null}
          name={(id) => roots().find((root) => root.rootId === id)?.name ?? id}
          open={(ref) => {
            serverSearch.set(false);
            void openScoped(ref);
          }}
        />
      </ModalDialog>
      <HostProvider value={appHost}>
        <If when={shellSearch() !== null}>
          <RecallSearch
            fleet={fleet}
            initialRootId={shellSearch()!}
            origin={null}
            open={(_, target) => openScoped(target.ref, target.anchor)}
            close={() => shellSearch.set(null)}
          />
        </If>
        <RoomJoin
          roots={roots}
          activeRootId={rootId}
          localRootId={localRootId}
          initialWorkspace={(targetRootId) => {
            const current = checkout();
            return current?.rootId === targetRootId ? current.path : undefined;
          }}
          resolveHost={resolveHost}
          open={(targetRootId, id) => openSessionOn(targetRootId, id, { kind: 'room' })}
        />
        <Each of={picker() ? [picker()!] : []} key={(choice) => choice.instance}>
          {(choice) => {
            const { root, targets, instance } = choice();
            return (
              <WorkspacePicker
                instance={instance}
                target={{
                  name: root.name,
                  hostFs: root.hostFs,
                  wslDistro: root.wslDistro,
                  query: rootClient(root.rootId).query,
                }}
                targets={targets}
                initialRootId={root.rootId}
                current={() => picker()?.instance === instance && !blocked()}
                close={(id) => {
                  if (picker()?.instance !== id) return false;
                  picker.set(null);
                  return true;
                }}
                validateTarget={(chosenRootId) => {
                  const dest = roots().find((r) => r.rootId === chosenRootId);
                  if (!dest || !dest.connected || !canWrite(dest)) {
                    return tr('Unavailable');
                  }
                  return null;
                }}
                create={(workspace, label, chosenRootId) => {
                  const dest = chosenRootId ? roots().find((r) => r.rootId === chosenRootId) : root;
                  if (!dest) {
                    reportRoots(new UiError('Could not open the conversation.'));
                    return;
                  }
                  openDraftOn(dest, workspace, label);
                }}
              />
            );
          }}
        </Each>
      </HostProvider>
      <Toaster />
      <HoldDictationOverlay />
      <UpdateCountdownBanner />
      <WhatsNewOverlay mobileDrawerOpen={whatsNewMobileDrawerOpen} />
    </View>
  );
}

function ScopedUi(props: {
  rootId: string;
  attach(id: string, runtime: UiRootProps<JSX.Element>['runtime']): () => void;
  report(reason: unknown): void;
}) {
  const application = signal<Awaited<ReturnType<typeof scopeRoot>> | null>(null);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void scopeRoot(props.rootId).then(
    (host) => {
      if (alive) application.set(host);
    },
    (reason) => {
      if (alive) props.report(reason);
    },
  );
  return (
    <If when={application()}>
      <RootPluginInstances
        application={application()!}
        rootId={props.rootId}
        attach={props.attach}
      />
    </If>
  );
}

function RootPluginInstances(props: {
  application: Awaited<ReturnType<typeof scopeRoot>>;
  rootId: string;
  attach(id: string, runtime: UiRootProps<JSX.Element>['runtime']): () => void;
}) {
  const plugins = createPlugins(props.application);
  cleanup(props.attach(props.rootId, plugins.runtime));
  return <PluginInstances plugins={plugins} />;
}

function WorkspaceSurface(props: { visible(): boolean; children: JSX.Element }) {
  return (
    <View
      style={{
        flex: 1,
        flexDirection: 'column',
        minHeight: 0,
        display: props.visible() ? 'flex' : 'none',
      }}
    >
      {props.children}
    </View>
  );
}

export const activate: UiModule<JSX.Element>['activate'] = (context) => {
  let prepare: () => Promise<unknown> = async () => context.restored;
  // The launcher and Settings › Quick tools show the same tools, commands and pages.
  const quick = createQuickTools(
    context.runtime,
    createHostQuickToolsDeployment(createHost(uiHost)),
  );
  return {
    exports: {
      quickTools: {
        kind: 'settings',
        search: () => quickSettingsItems(quick),
        render: ({ input }) => (
          <QuickToolsSettings quick={quick} input={input as SettingsPageInput | undefined} />
        ),
      },
      root: {
        kind: 'root',
        render: (props) => (
          <App
            {...props}
            quick={quick}
            saveWith={(next) => {
              prepare = next;
              return () => {
                if (prepare === next) prepare = async () => null;
              };
            }}
          />
        ),
      },
    },
    prepareReload: async () => {
      await quick.whenIdle();
      return prepare();
    },
  };
};
