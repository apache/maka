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

import { shouldShowCurrentWorkspaceScope } from '../../../../plugins/agent/conversations/ui/botWorkspaceUi';
import { delayed } from './delayed';
import { AgentLoader, LOADING_DELAY_MS, LoadingIndicator, SidebarListSkeleton } from './Loading';
import {
  Button,
  radius,
  textTooltip,
  fontSizes,
  fontWeights,
  sectionHeaderTextStyle,
  bodyTextStyle,
  menuDetailTextStyle,
} from './ui';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { appUpdater } from './appUpdater';
import { errorText, message, renderText, UiError } from './text';
import { toast } from './toastStore';
import { tr, isRtlLayout } from './locale';
import {
  batch,
  cleanup,
  computed,
  effect,
  fontScale,
  inputAction,
  lifecycle,
  signal,
  Text,
  untracked,
  View,
  Image,
  List,
  platform,
  reduceMotion,
} from 'nsh';
import type { JSX, ListRef, Signal, ViewRef } from 'nsh';
import { MenuItem, Switch, Tab, Tabs } from 'nsh/base';
import logo from './assets/maka.png';
import { keymap } from 'nsh';
import {
  C,
  compact,
  captionTextStyle,
  controlStyle,
  controlHoverStyle,
  controlFocusStyle,
  controlDisabledStyle,
  floatingStyle,
  ink,
  controlWellRadius,
  lineWidth,
  PILL,
  quietFocusStyle,
  layered,
  menuRowHoverStyle,
  menuRowStyle,
  raisedControlStyle,
  segmentedThumbStyle,
  sidebarSelectedRowStyle,
  sidebarSelectedUsesSheet,
  stateLayer,
} from './ui';
import { createDropSession, DragGhostOverlay } from './dragDrop';
import { Icon } from './Icon';
import type {
  Browsing,
  BrowserProject,
  BrowserScope,
  BrowserSessionGroup,
  BrowserWorkspace,
} from './browsing';
import { createHost, HostProvider, useHost, type Host } from './host';
import type { UiHost } from '../../../../packages/plugin-sdk/src/workbench.js';
import { ComputerFilterPopover, type WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { scopeRoot } from './rootClient';
import {
  buildLogicalSessionGroups,
  buildSessionSubtitle,
  collectLogicalGroupUnreadTargets,
  collectMultiComputerBotWorkers,
  countBotOpenChoices,
  collectMultiComputerUnreadTargets,
  collectRemoteProjectUnreadTargets,
  hasAnyBotUnread,
  isAnyBotSelected,
  isRemoteRowKey,
  mergeMultiComputerSidebar,
  remoteRowKey,
  type FleetMarkReadTarget,
  type MultiComputerBotWorker,
  type UnifiedSessionEntry,
  type UnifiedSidebarGroup,
} from './sidebarMultiComputer';
import { sessionKey, type ScopedSessionRef } from './scopedRoots';
import { pathBasename, splitPathSegments } from './pathUtils';
import { ProjectMenuItems } from './ProjectActions';
import type { SidebarProjectRemoveTarget } from './projectRegistration';
import { SessionActions } from './SessionActions';
import {
  SessionGroupCreateDialog,
  SessionGroupDeleteDialog,
  SessionGroupMenuItems,
  SessionGroupRenameDialog,
  SessionMoveToGroupDialog,
} from './SessionGroupActions';
import {
  assignSessionToLogicalGroup,
  createSessionGroup,
  createSessionGroupCreationCache,
  deleteLogicalSessionGroup,
  renameLogicalSessionGroup,
  resolveCreateGroupTargetRoot,
  type GroupControlHost,
  type LogicalSessionGroup,
  type MultiHostGroupMutationSummary,
  type SessionGroup,
} from './sessionGroups';
import { evaluateAutoLoad, type AutoLoadRequest } from './scopedRoots';
import { SessionMenuItems, type SessionMenuAction } from './SessionMenu';

import {
  canDropSessionOnFolder,
  desktopSidebarGroups,
  folderDropTargetForRoot,
  groupWorkspace,
  mergeGroupedSessions,
  mergeUnreadSessions,
  projectSessionLimit,
  projectUnreadSessions,
  sessionBelongsToFolder,
  withinLimit,
  type ConversationGroup,
  type FolderDropTarget,
} from './conversationGroups';
import type { UnreadSummary } from './notifications';
import {
  sidebarPreferences,
  type SidebarFeature,
  type SidebarSortMode,
} from './sidebarPreferences';
import {
  formatSidebarRelativeTime,
  isValidRelativeTimestamp,
  nextMinuteTickDelay,
} from './sidebarRelativeTime';
import { workspaceSessions } from './sessionNesting';
import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import {
  hasForkPrefix,
  performSessionAction,
  sessionActionTarget,
  SessionRevisionConflict,
  unwrapControlReceipt,
  type SessionAction,
  type SessionActionTarget,
} from './sessionLifecycle';
import { sessionStatusCaption } from './sessionStatus';
import { CONTROL_RADIUS } from './sideCardLayout';
import {
  ownTitleBar,
  sidebarIconSize,
  sidebarRowHeight,
  TITLE_BAR_HEIGHT,
  windowDrag,
} from './chrome';
import { SidebarUpdateButton } from './SidebarUpdateButton';
import { WhatsNewSidebarCard } from './WhatsNew';
import {
  ContextMenu,
  Menu,
  Popover,
  holdSidebarHover,
  inlineSidebarTitle,
  sidebarTopInset,
} from './Workbench';

export type WorkspaceBrowserProps = {
  openRooms?: (() => void) | undefined;
  modeSwitch?: (() => JSX.Element) | undefined;
  fleet?: WorkspaceBrowserFleet | undefined;
  /** Present while the browser floats on hover over the collapsed sidebar: docks it. */
  pinSidebar?: (() => void) | undefined;
  sidebarHover?: ((entered: boolean, unmounted?: boolean) => void) | undefined;
  initialScrollY?: (() => number) | undefined;
  onScrollYChange?: ((y: number) => void) | undefined;
  docked(): boolean;
  connectionLost(): boolean;
  browsing: Browsing;
  selected(): string | null;
  switching(): boolean;
  focusRequest(): boolean;
  focusHandled(): void;
  attach(node: ViewRef): void;
  onFocusChange?(focused: boolean): void;
  active?(): boolean;
  visible?(): boolean;
  close(): void;
  /** Collapses the docked browser, from the toggle in its top row. */
  collapse(expectedSessionId: string | null): void;
  /** Resolves whether it opened; a side question opens as its card beside its conversation. */
  selectSession(id: string, expectedSessionId: string | null): Promise<boolean | 'superseded'>;
  create(
    workspace: BrowserWorkspace,
    expectedSessionId: string | null,
    label?: string,
  ): Promise<void>;
  newConversation(expectedSessionId: string | null): void;
  /** Opens the external conversation importer, optionally scoped to a project/computer. */
  importConversation?(options?: { cwd?: string; workspacePath?: string; rootId?: string }): void;
  /** Registers a project directory from the sidebar without switching sessions. */
  addProject?(): void;
  /** Whether a project registration or native folder dialog is currently in flight. */
  addingProject?(): boolean;
  /** Renames a registered sidebar project. */
  renameProject?(project: BrowserProject): void;
  /** Removes a sidebar project or workspace group (archiving its active conversations). */
  removeProject?(target: SidebarProjectRemoveTarget): void;
  /** Whether a sidebar project action (rename/remove/restore) is currently in flight. */
  projectActionBusy?(): boolean;
  /** Open the persistent Bot; absent when the Bot mode is not offered. */
  openBot?(expectedSessionId: string | null): void;
  /** Whether the Automations workspace is currently shown in the main pane. */
  automationsActive?(): boolean;
  /** Open the Automations workspace in the main pane. */
  openAutomations?(): void;
  /** The Bot Session, listed only through its own entry. */
  botSession?(): string | null | undefined;
  /** The conversations the Bot created; the running and waiting ones show under its entry. */
  botWorkers?(): readonly AgentSession[];
  /** Count of open Bot action items (choices + waiting workers) for the local root. */
  botOpenChoicesCount?(): number;
  /** Waiting (and currently viewed sticky) children eligible to bubble under their parent. */
  bubbledChildren?(): readonly AgentSession[];
  /** Pin a selected bubble row in place until the user navigates away. */
  onSelectBubble?(bubble: AgentSession | null): void;
  /** Top-level root of the currently open child conversation, highlighted without inserting a row. */
  selectedRoot?(): string | null;
  settings(expectedSessionId: string | null): void;
  search(expectedSessionId: string | null): void;
  changeSession(action: SessionAction, expectedSessionId: string | null): Promise<void>;
  changeSessionWorkspace?(
    session: SessionActionTarget,
    path: string,
    options?: { unpin?: boolean },
  ): Promise<boolean>;
  /** Whether a conversation can open in a pane beside the current one. */
  canOpenBeside?(): boolean;
  /** The conversations open beside the selected one, marked like a selected row. */
  beside?(): readonly string[];
  openBeside?(sessionId: string): void;
  /**
   * The keys of the collapsed workspace groups, kept by the owner, whose
   * next and previous conversation skip them.
   */
  /** Shared unread summary driving the app badge and sidebar mark-read controls. */
  unread?(): UnreadSummary;
  /** Root-catalog unread conversations eligible to merge into top-level sidebar groups. */
  rootUnread?(): readonly AgentSession[];
  /** Whether the full app-wide unread snapshot (catalog + Bot head) is ready for bulk clear. */
  unreadReady?(): boolean;
  /** Marks specific conversations as read without switching to them. */
  markSessionsRead?(sessions: readonly AgentSession[]): void;
  /** Marks every unread conversation (including Bot outbox) as read. */
  markAllRead?(): void;
  /** Whether a bulk mark-read action is currently in flight. */
  markingRead?(): boolean;
  collapsedGroups?: Signal<ReadonlySet<string>>;
  expandedProjects?: Signal<ReadonlySet<string>>;
};

type WorkspaceGroup = ConversationGroup<BrowserProject> & { name: string };

// Nested rows' guide line, a little inside the parent's title.
const guideInset = 10;
const nestInset = 16;
// 16pt folderOpen icon + 8pt gap inside a project group row.
const projectIndent = 24;
const sidebarPadding = platform.idiom === 'terminal' ? 12 : 16;
// The line runs on past a row, or bends into the last one of its family.
function GuideLine(props: { last(): boolean; height(): number; offset?: () => number }) {
  return (
    <View
      style={[
        props.last()
          ? {
              position: 'absolute',
              start: guideInset + (props.offset?.() ?? 0),
              top: 0,
              width: nestInset - guideInset,
              height: props.height() / 2,
              borderStartWidth: 1,
              borderBottomWidth: 1,
              borderBottomStartRadius: radius(6),
              borderColor: C.muted,
            }
          : {
              position: 'absolute',
              start: guideInset + (props.offset?.() ?? 0),
              top: 0,
              bottom: 0,
              width: 1,
              backgroundColor: C.muted,
            },
        // The row separator's color is lost on the sidebar; quieter text is not.
        { opacity: 0.45, pointerEvents: 'none' },
      ]}
    />
  );
}
// At most this many of the Bot's running or waiting conversations show under it.
const botWorkerCap = 5;

function ConversationSortSwitch(props: {
  value: SidebarSortMode;
  onChange: (mode: SidebarSortMode) => void;
}) {
  const options = (): readonly { value: SidebarSortMode; label: string }[] => [
    { value: 'project', label: tr('Group conversations by project') },
    { value: 'group', label: tr('Group conversations by group') },
    { value: 'time', label: tr('Group conversations by time') },
  ];
  return (
    <Tabs
      orientation="horizontal"
      accessibilityLabel={tr('Conversation grouping')}
      style={{
        flexDirection: 'row',
        alignItems: 'center',
        flexShrink: 0,
        minHeight: 24,
        padding: 2,
        gap: 2,
        borderRadius: controlWellRadius(radius(PILL), 2),
        backgroundColor: ink(0.055),
      }}
      indicatorStyle={{
        top: 2,
        bottom: 2,
        ...segmentedThumbStyle(),
        borderRadius: radius(PILL),
      }}
    >
      <Each of={options()} key={(option) => option.value}>
        {(option) => {
          const selected = () => props.value === option().value;
          return (
            <Tab
              selected={selected()}
              onPress={() => props.onChange(option().value)}
              style={{
                minHeight: 20,
                // 2pt track inset + 6pt tab padding aligns the trailing label on the sidebar's 8pt spine.
                paddingHorizontal: 6,
                paddingVertical: 2,
                borderRadius: radius(PILL),
                flexShrink: 0,
                justifyContent: 'center',
                alignItems: 'center',
                transitionProperty: 'background-color',
                transitionDuration: reduceMotion() ? 0 : 120,
                transitionTimingFunction: 'ease-out',
              }}
              hoverStyle={{ backgroundColor: selected() ? 'transparent' : stateLayer('hover') }}
              activeStyle={{
                backgroundColor: selected() ? 'transparent' : stateLayer('press'),
                opacity: 0.72,
              }}
              focusVisibleStyle={quietFocusStyle()}
            >
              <Text
                style={[
                  {
                    ...menuDetailTextStyle,
                    fontWeight: fontWeights.medium,
                    color: selected() ? C.text : C.secondary,
                  },
                  { numberOfLines: 1 },
                ]}
              >
                {option().label}
              </Text>
            </Tab>
          );
        }}
      </Each>
    </Tabs>
  );
}

/** What a branch is, for its row. Forks renamed or titled before the prefix still read as forks. */
function branchCaption(session: { title: string; branch?: AgentSession['branch'] }): string {
  if (session.branch?.side) return tr('Side question');
  return session.branch && !hasForkPrefix(session.title) ? tr('Fork') : '';
}

export function WorkspaceBrowser(props: WorkspaceBrowserProps) {
  const navText = () => (platform.idiom === 'terminal' ? C.text : C.secondary);
  const selectedNavText = (selected: boolean) => ({
    fontSize: fontSizes.secondary,
    color: selected && platform.idiom !== 'terminal' ? C.text : navText(),
    fontWeight: selected && platform.idiom !== 'terminal' ? fontWeights.medium : undefined,
  });
  const automationsSelected = () =>
    Boolean(props.fleet?.automationsActive?.() || props.automationsActive?.());
  const botSelected = () => {
    const fleet = props.fleet;
    return isAnyBotSelected({
      automationsActive: automationsSelected(),
      localRootId: fleet?.localRootId ?? null,
      localBotSessionId: props.botSession?.() ?? null,
      localSelectedId: props.selected(),
      selectedRef: fleet?.selectedRef() ?? null,
      botStates: fleet?.catalog.botStates() ?? new Map(),
    });
  };
  // Desktop rows hold one line; the terminal's also name the workspace.
  const rowHeight = () =>
    platform.idiom === 'terminal' ? (compact() ? 32 : 48) : sidebarRowHeight();
  const navigationRowHeight = () =>
    platform.idiom === 'terminal' ? (compact() ? 32 : 40) : sidebarRowHeight();
  const browser = props.browsing;
  const host = useHost();
  const listDockHeight = signal<number | null>(null);
  const listDockWidth = signal<number | null>(null);
  const unreadSummary = computed<UnreadSummary>(() => {
    if (props.unread) return props.unread();
    const bot = props.botSession?.() ?? null;
    const sessions = browser
      .sessions()
      .filter((session) => !session.archived && session.id !== bot && session.hasUnread);
    return { sessions, bot: null, count: sessions.length };
  });
  const multiComputerUnread = computed(() => {
    const fleet = props.fleet;
    if (!fleet) return null;
    return collectMultiComputerUnreadTargets({
      localRootId: fleet.localRootId,
      localUnread: unreadSummary(),
      roots: fleet.roots(),
      remoteUnreadRows: fleet.catalog.unreadSessions?.() ?? [],
      botStates: fleet.catalog.botStates(),
      computerFilter: fleet.computerFilter(),
    });
  });
  const hasLocalSurface = () => !props.fleet || props.fleet.localRootId !== null;
  const isMarkingRead = () =>
    Boolean(props.markingRead?.()) || Boolean(props.fleet?.markingRead?.());
  const canMarkAllRead = () => {
    const plan = multiComputerUnread();
    if (plan && props.fleet?.markReadTargets) {
      if (plan.includeLocal) {
        if (props.markAllRead && props.unreadReady && !props.unreadReady()) return false;
        if (!props.markAllRead) {
          return (props.fleet.catalog.unreadReady?.() ?? true) && plan.remoteTargets.length > 0;
        }
      }
      if (!(props.fleet.catalog.unreadReady?.() ?? true)) return false;
      return plan.hasAny;
    }
    if (!props.markAllRead) return false;
    if (props.unreadReady && !props.unreadReady()) return false;
    const summary = unreadSummary();
    return (
      summary.bot !== null || summary.sessions.some((session) => Boolean(session.tailMessageId))
    );
  };
  const handleMarkAllRead = () => {
    const plan = multiComputerUnread();
    if (plan && props.fleet?.markReadTargets) {
      if (plan.includeLocal && (plan.localSessions.length > 0 || plan.localBot !== null)) {
        props.markAllRead?.();
      }
      if (plan.remoteTargets.length > 0 || plan.remoteRootIds.length > 0) {
        void props.fleet.markReadTargets(plan.remoteTargets, {
          expandUnreadRoots: plan.remoteRootIds,
        });
      }
      return;
    }
    props.markAllRead?.();
  };
  const sortMode = (): SidebarSortMode =>
    platform.idiom !== 'terminal' && browser.filter() === 'all'
      ? sidebarPreferences.sortMode()
      : 'project';
  const sortByTime = () => sortMode() === 'time';
  const sortByGroup = () => sortMode() === 'group';
  const showProjectsSection = () =>
    platform.idiom !== 'terminal' && browser.filter() === 'all' && sortMode() === 'project';
  const showGroupsSection = () =>
    platform.idiom !== 'terminal' && browser.filter() === 'all' && sortMode() === 'group';
  const visibleSessions = computed(() => {
    const bot = props.botSession?.() ?? null;
    const loaded = browser.sessions();
    const rootUnread = props.rootUnread?.() ?? [];
    const merged =
      browser.filter() === 'all' && browser.scope().kind === 'all'
        ? mergeUnreadSessions(
            sortByGroup() ? mergeGroupedSessions(loaded, browser.groupedSessions()) : loaded,
            rootUnread,
          )
        : loaded;
    return workspaceSessions(merged, bot, browser.filter(), platform.idiom !== 'terminal');
  });
  const unreadIds = computed(() => {
    const ids = new Set<string>();
    for (const session of visibleSessions()) {
      if (!session.archived && session.hasUnread) ids.add(session.id);
    }
    for (const session of unreadSummary().sessions) {
      if (!session.archived && session.hasUnread) ids.add(session.id);
    }
    const fleet = props.fleet;
    if (fleet) {
      for (const row of fleet.catalog.merged().rows) {
        if (!row.session.archived && row.session.hasUnread) ids.add(remoteRowKey(row.ref));
      }
    }
    return ids;
  });
  const botUnread = computed(() => {
    const fleet = props.fleet;
    const localBotUnread = unreadSummary().bot !== null;
    if (!fleet) return !botSelected() && localBotUnread;
    return hasAnyBotUnread({
      localRootId: fleet.localRootId,
      localBotUnread,
      roots: fleet.roots(),
      botStates: fleet.catalog.botStates(),
      computerFilter: fleet.computerFilter(),
      excludeRootId: botSelected() ? fleet.activeRootId() : null,
    });
  });
  const botOpenChoiceCount = computed(() => {
    const fleet = props.fleet;
    const localFromProp = props.botOpenChoicesCount?.();
    if (!fleet) return localFromProp ?? 0;
    const localCount =
      localFromProp ??
      (fleet.localRootId !== null
        ? (fleet.catalog.botStates().get(fleet.localRootId)?.openChoiceCount ?? 0)
        : 0);
    return countBotOpenChoices({
      localRootId: fleet.localRootId,
      localOpenChoiceCount: localCount,
      roots: fleet.roots(),
      botStates: fleet.catalog.botStates(),
      computerFilter: fleet.computerFilter(),
    });
  });
  // Running and waiting first-hand work of the Bot across connected computers, waiting first;
  // the open one stays while it is open. The rest are on each Bot's page.
  const botWorkersSummary = computed<{
    visible: MultiComputerBotWorker[];
    overflowCount: number;
  }>(() => {
    if (platform.idiom === 'terminal') return { visible: [], overflowCount: 0 };
    const fleet = props.fleet;
    if (!fleet) {
      const selected = props.selected();
      const sorted = (props.botWorkers?.() ?? [])
        .filter(
          (session) =>
            !session.archived && (session.activity !== 'idle' || session.id === selected),
        )
        .sort(
          (a, b) =>
            Number(b.activity === 'waiting') - Number(a.activity === 'waiting') ||
            b.updatedAt - a.updatedAt,
        )
        .map(
          (session): MultiComputerBotWorker => ({
            key: session.id,
            rootId: null,
            sessionId: session.id,
            title: session.title,
            activity: session.activity,
            updatedAt: session.updatedAt,
            computerLabel: null,
            rootKind: 'local',
          }),
        );
      return {
        visible: sorted.slice(0, botWorkerCap),
        overflowCount: Math.max(0, sorted.length - botWorkerCap),
      };
    }
    return collectMultiComputerBotWorkers({
      localRootId: fleet.localRootId,
      roots: fleet.roots(),
      localWorkers: props.botWorkers?.() ?? [],
      botStates: fleet.catalog.botStates(),
      selectedRef: fleet.selectedRef(),
      localSelectedId: props.selected(),
      computerFilter: fleet.computerFilter(),
      limit: botWorkerCap,
    });
  });
  const shownBotWorkers = () => botWorkersSummary().visible;
  const moreBotWorkers = () => botWorkersSummary().overflowCount;
  const activeBotWorkers = () => shownBotWorkers();
  const isBotWorkerSelected = (worker: MultiComputerBotWorker) => {
    if (automationsSelected()) return false;
    const fleet = props.fleet;
    if (fleet && worker.rootId !== null) {
      const ref = fleet.selectedRef();
      return ref?.rootId === worker.rootId && ref.sessionId === worker.sessionId;
    }
    return props.selected() === worker.sessionId;
  };
  const openBotNav = (origin: string | null) => {
    if (props.fleet?.openBotOn) props.fleet.openBotOn();
    else props.openBot?.(origin);
  };
  const openAutomationsNav = () => {
    if (props.fleet?.openAutomationsOn) props.fleet.openAutomationsOn();
    else props.openAutomations?.();
  };
  const choosingWorkspace = signal(false);

  const moreFeaturesOpen = signal(false);
  const addingProject = () => Boolean(props.addingProject?.());
  const setMoreFeaturesOpen = (open: boolean) => moreFeaturesOpen.set(open);
  const groupDialog = signal<
    | { kind: 'create'; targetRootId: string | null }
    | { kind: 'rename'; group: LogicalSessionGroup }
    | { kind: 'delete'; group: LogicalSessionGroup }
    | {
        kind: 'move';
        targetRootId: string | null;
        sessionId: string;
        currentGroupId: string | null;
      }
    | null
  >(null);
  const groupBusyCount = signal(0);
  const groupBusy = () => groupBusyCount() > 0;
  const workspaceMoveCount = signal(0);
  const workspaceMoving = () => workspaceMoveCount() > 0;
  const actions = signal<{
    session: SessionActionTarget;
    origin: string | null;
    action: SessionMenuAction;
  } | null>(null);
  type PendingRemoteAction = {
    ref: ScopedSessionRef;
    session: SessionActionTarget;
    action: SessionMenuAction;
    host: Host;
  };
  const remoteActions = signal<PendingRemoteAction | null>(null);
  let remoteActionIntent = 0;
  const invalidateRemoteActionIntent = () => {
    remoteActionIntent += 1;
  };
  cleanup(invalidateRemoteActionIntent);
  const isFleetRootConnected = (rootId: string) =>
    Boolean(props.fleet?.roots().some((root) => root.rootId === rootId && root.connected));
  const openRemoteSessionAction = (entry: UnifiedSessionEntry, action: SessionMenuAction) => {
    if (!alive || entry.mirrored || !isFleetRootConnected(entry.ref.rootId)) return;
    const intent = ++remoteActionIntent;
    void Promise.resolve(scopeRoot(entry.ref.rootId))
      .then((scopedApplication) => {
        if (!alive || intent !== remoteActionIntent || !isFleetRootConnected(entry.ref.rootId))
          return;
        const scoped = createHost(scopedApplication as unknown as UiHost);
        remoteActions.set({
          ref: entry.ref,
          session: sessionActionTarget(entry.session),
          action,
          host: scoped,
        });
      })
      .catch((cause) => {
        if (!alive || intent !== remoteActionIntent) return;
        toast.show({
          id: 'workbench.remote-session-action-error',
          tone: 'danger',
          message: renderText(errorText(cause, 'Could not open the conversation.')),
        });
      });
  };
  const runRemoteSessionAction = async (target: PendingRemoteAction, action: SessionAction) => {
    if (action.kind === 'remove' && props.fleet?.confirmRemoteSessionRemoval) {
      const current = () =>
        alive && remoteActions() === target && isFleetRootConnected(target.ref.rootId);
      if (!(await props.fleet.confirmRemoteSessionRemoval(target.ref, current)) || !current())
        return;
    }
    const result = await performSessionAction(
      async (method, input) =>
        unwrapControlReceipt(method, (await target.host.control(method, input)).reply),
      action,
    );
    props.fleet?.catalog.refresh();
    if (result.kind === 'forked') {
      props.fleet?.openSession({
        rootId: target.ref.rootId,
        sessionId: result.session.id,
        kind: result.session.kind === 'room' ? 'room' : 'agent',
      });
    } else if (result.kind === 'removed') {
      props.fleet?.onRemoteSessionRemoved?.(target.ref);
    }
  };

  const viewportHeight = signal(160);
  // One shared minute-aligned clock for all desktop conversation rows, paused only while backgrounded.
  const relativeTimeNow = signal(Date.now());
  const clockVisible = computed(
    () => platform.idiom !== 'terminal' && lifecycle() !== 'background',
  );
  effect(() => {
    if (!clockVisible()) return;
    const now = Date.now();
    relativeTimeNow.set(now);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const schedule = (current: number) => {
      timer = setTimeout(() => {
        const next = Date.now();
        relativeTimeNow.set(next);
        schedule(next);
      }, nextMinuteTickDelay(current));
    };
    schedule(now);
    cleanup(() => {
      if (timer !== undefined) clearTimeout(timer);
    });
  });
  let navigationTarget: ViewRef | undefined;
  let list: ListRef | undefined;
  const rootFocused = signal(false);
  effect(() => {
    if (rootFocused() && (props.active?.() ?? true))
      return keymap.bind('escape', escape, { when: 'always' });
  });
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const scopeLabel = () => {
    const scope = browser.scope();
    if (scope.kind === 'all') return tr('All workspaces');
    if (scope.kind === 'project')
      return (
        browser.projects().find((project) => project.reference.id === scope.projectId)?.name ??
        tr('Project')
      );
    const firstPath = visibleSessions()[0]?.workspace.path;
    return (firstPath ? splitPathSegments(firstPath).at(-1) : undefined) ?? tr('Workspace');
  };
  const scopes = computed(() => [
    { id: 'all', title: tr('All workspaces'), detail: '', scope: { kind: 'all' } as BrowserScope },
    ...(shouldShowCurrentWorkspaceScope(props.selected(), botSelected())
      ? [
          {
            id: 'workspace',
            title: tr('Current workspace'),
            detail: '',
            scope: { kind: 'workspace', sessionId: props.selected()! } as BrowserScope,
          },
        ]
      : []),
    ...browser
      .projects()
      .filter((project) => !project.archived)
      .map((project) => ({
        id: project.reference.id,
        title: project.name,
        detail: project.path ?? tr('Unavailable'),
        scope: { kind: 'project', projectId: project.reference.id } as BrowserScope,
      })),
  ]);
  const bubbledChildren = () =>
    platform.idiom === 'terminal' || browser.filter() !== 'all'
      ? []
      : (props.bubbledChildren?.() ?? []);
  const sessionsById = computed(() => {
    const map = new Map(visibleSessions().map((session) => [session.id, session]));
    for (const child of bubbledChildren()) {
      if (!map.has(child.id)) map.set(child.id, child);
    }
    return map;
  });
  const scopesById = computed(() => new Map(scopes().map((scope) => [scope.id, scope])));
  const firstUnpinned = computed(() => visibleSessions().find((session) => !session.pinned)?.id);
  const hasPinned = () => visibleSessions()[0]?.pinned === true;
  const collapsed = props.collapsedGroups ?? signal<ReadonlySet<string>>(new Set());
  const expanded = props.expandedProjects ?? signal<ReadonlySet<string>>(new Set());
  const projectsById = computed(
    () => new Map(browser.projects().map((project) => [project.reference.id, project])),
  );
  type SessionDropTarget =
    | { kind: 'pin' }
    | { kind: 'unpin' }
    | { kind: 'group'; groupKey: string }
    | { kind: 'ungroup' }
    | { kind: 'folder'; groupKey: string }
    | { kind: 'row'; sessionId: string };
  type ResolvedDropTarget =
    | { kind: 'pin'; label: string }
    | { kind: 'unpin'; label: string }
    | { kind: 'group'; groupKey: string; logicalGroup: LogicalSessionGroup; label: string }
    | { kind: 'ungroup'; label: string }
    | { kind: 'folder'; group: UnifiedSidebarGroup; label: string };
  const draggingGroupedSession = signal(false);
  const hasMultipleComputers = () => {
    const fleet = props.fleet;
    if (!fleet) return false;
    return fleet.roots().length > 1 || fleet.wslEnvs().length > 0;
  };
  const hasLocalRoot = () =>
    props.fleet ? props.fleet.roots().some((root) => root.kind === 'local') : true;
  const localWorkspaceLabel = (workspace: { projectId?: string | null; path: string }) => {
    const project = workspace.projectId ? projectsById().get(workspace.projectId) : undefined;
    return project?.name ?? (pathBasename(workspace.path) || workspace.path);
  };
  const localGroups = computed(() => {
    const raw = desktopSidebarGroups(visibleSessions(), browser.projects(), bubbledChildren(), {
      mode: sortMode(),
      customGroups: browser.sessionGroups(),
      withEmpty: browser.filter() === 'all',
      attachBubbles: browser.filter() === 'all' && platform.idiom !== 'terminal',
      showEmptyUngrouped: sortByGroup() && draggingGroupedSession(),
    });
    return raw.map((group): WorkspaceGroup => {
      const name = group.pinned
        ? tr('Pinned')
        : group.key === 'time:recent'
          ? tr('Recent')
          : group.key === 'ungrouped'
            ? tr('Ungrouped')
            : group.customGroup
              ? group.customGroup.name
              : (group.project?.name ?? (pathBasename(group.path!) || group.path!));
      return { ...group, name };
    });
  });
  const remoteSessionGroupsMap = computed<ReadonlyMap<string, readonly SessionGroup[]>>(() => {
    const fleet = props.fleet;
    if (!fleet) return new Map();
    const map = new Map<string, readonly SessionGroup[]>();
    for (const [rId, state] of fleet.catalog.sessionGroups()) {
      map.set(rId, state.groups);
    }
    return map;
  });
  const groupsByRootMap = computed<ReadonlyMap<string, readonly SessionGroup[]>>(() => {
    const map = new Map<string, readonly SessionGroup[]>();
    const fleet = props.fleet;
    if (!fleet) {
      map.set('', browser.sessionGroups());
      return map;
    }
    if (fleet.localRootId !== null) {
      map.set(fleet.localRootId, browser.sessionGroups());
    }
    for (const [rId, list] of remoteSessionGroupsMap()) {
      map.set(rId, list);
    }
    if (fleet.localRootId === null) {
      const activeId = fleet.activeRootId();
      if (activeId && !map.has(activeId)) {
        map.set(activeId, browser.sessionGroups());
      }
    }
    return map;
  });
  const availableLogicalGroups = computed<LogicalSessionGroup[]>(() => {
    const fleet = props.fleet;
    if (!fleet) {
      return browser.sessionGroups().map((cg) => {
        const backing = { rootId: '', groupId: cg.id, name: cg.name };
        return { key: `root::${cg.id}`, name: cg.name, backing: [backing], primary: backing };
      });
    }
    return buildLogicalSessionGroups({
      localRootId: fleet.localRootId,
      activeRootId: fleet.activeRootId(),
      roots: fleet.roots(),
      localGroups: browser.sessionGroups(),
      remoteSessionGroups: remoteSessionGroupsMap(),
      computerFilter: fleet.computerFilter(),
    });
  });
  const allSessionGroupsLoaded = computed(() => {
    const fleet = props.fleet;
    if (!fleet) return browser.sessionGroupsLoaded();
    const filterRoot = fleet.computerFilter();
    if (filterRoot !== null) {
      if (fleet.localRootId !== null && filterRoot === fleet.localRootId) {
        return browser.sessionGroupsLoaded();
      }
      if (!isFleetRootConnected(filterRoot)) return true;
      const state = fleet.catalog.sessionGroups().get(filterRoot);
      return state ? state.loaded || state.error !== undefined : false;
    }
    if (fleet.localRootId !== null && !browser.sessionGroupsLoaded()) return false;
    for (const r of fleet.roots()) {
      if (fleet.localRootId !== null && r.rootId === fleet.localRootId) continue;
      if (!r.connected || !r.endpoints.includes('agent')) continue;
      const state = fleet.catalog.sessionGroups().get(r.rootId);
      if (state && !state.loaded && state.error === undefined) return false;
    }
    return true;
  });
  const activeSessionGroupsError = computed(() => {
    const fleet = props.fleet;
    if (!fleet) return browser.sessionGroupsError();
    const filterRoot = fleet.computerFilter();
    if (filterRoot !== null) {
      if (fleet.localRootId !== null && filterRoot === fleet.localRootId) {
        return browser.sessionGroupsError();
      }
      const err = fleet.catalog.sessionGroups().get(filterRoot)?.error;
      return err ? renderText(errorText(err, 'Could not load conversations.')) : '';
    }
    if (fleet.localRootId !== null && browser.sessionGroupsError()) {
      return browser.sessionGroupsError();
    }
    for (const state of fleet.catalog.sessionGroups().values()) {
      if (state.error !== undefined) {
        return renderText(errorText(state.error, 'Could not load conversations.'));
      }
    }
    return browser.sessionGroupsError();
  });
  const unifiedSidebar = computed(() => {
    const fleet = props.fleet;
    if (!fleet) {
      const entries = new Map<string, UnifiedSessionEntry>();
      for (const [id, session] of sessionsById()) {
        entries.set(id, {
          key: id,
          ref: { rootId: '', sessionId: id, kind: 'agent' },
          session,
          isLocal: true,
          mirrored: false,
          root: null,
          projectLabel: localWorkspaceLabel(session.workspace),
        });
      }
      const groups: UnifiedSidebarGroup[] = localGroups().map((g) => ({
        ...g,
        checkouts: [],
        headerComputer: null,
        logicalGroup: g.customGroup
          ? {
              key: `root::${g.customGroup.id}`,
              name: g.customGroup.name,
              backing: [{ rootId: '', groupId: g.customGroup.id, name: g.customGroup.name }],
              primary: { rootId: '', groupId: g.customGroup.id, name: g.customGroup.name },
            }
          : null,
        remoteOnly: false,
      }));
      return { groups, entriesByKey: entries };
    }
    const useFleetData = hasMultipleComputers() || fleet.localRootId === null;
    const combinedRemoteRows = (() => {
      if (!useFleetData) return [];
      const baseRows = fleet.catalog.merged().rows;
      if (!sortByGroup()) return baseRows;
      const extraGrouped = fleet.catalog.groupedRows();
      if (extraGrouped.length === 0) return baseRows;
      const seen = new Set(baseRows.map((row) => remoteRowKey(row.ref)));
      const missing = extraGrouped.filter((row) => !seen.has(remoteRowKey(row.ref)));
      return missing.length > 0 ? [...baseRows, ...missing] : baseRows;
    })();
    const merged = mergeMultiComputerSidebar({
      localRootId: fleet.localRootId,
      activeRootId: fleet.activeRootId(),
      roots: fleet.roots(),
      localGroups: localGroups(),
      localCustomGroups: browser.sessionGroups(),
      remoteSessionGroups: useFleetData ? remoteSessionGroupsMap() : undefined,
      showEmptyUngrouped: sortByGroup() && draggingGroupedSession(),
      localSessionsById: sessionsById(),
      localWorkspaceLabel,
      remoteRows: combinedRemoteRows,
      remoteProjectGroups: useFleetData ? fleet.catalog.groups() : [],
      repoIdentity: (rId, p) => fleet.catalog.repoIdentity(rId, p),
      computerFilter: fleet.computerFilter(),
      sortMode: sortMode(),
      filter: browser.filter(),
    });
    return {
      ...merged,
      groups: merged.groups.map((group) => {
        const name = group.pinned
          ? tr('Pinned')
          : group.key === 'time:recent'
            ? tr('Recent')
            : group.key === 'ungrouped'
              ? tr('Ungrouped')
              : group.name;
        return name === group.name ? group : { ...group, name };
      }),
    };
  });
  const groups = computed(() => unifiedSidebar().groups);
  const entriesByKey = computed(() => unifiedSidebar().entriesByKey);
  const remoteUnreadInGroup = (group: UnifiedSidebarGroup): FleetMarkReadTarget[] => {
    const targets: FleetMarkReadTarget[] = [];
    const entries = entriesByKey();
    for (const id of group.sessions) {
      if (!isRemoteRowKey(id)) continue;
      const entry = entries.get(id);
      if (
        !entry ||
        entry.isLocal ||
        entry.mirrored ||
        !entry.root?.connected ||
        entry.session.archived ||
        !entry.session.hasUnread ||
        !entry.session.tailMessageId
      ) {
        continue;
      }
      targets.push({
        kind: 'session',
        rootId: entry.ref.rootId,
        sessionId: entry.ref.sessionId,
      });
    }
    return targets;
  };
  const nestedRows = computed(() => new Set(groups().flatMap((group) => [...group.nested])));
  const pinnedRows = computed(
    () => new Set(groups().find((group) => group.pinned)?.sessions ?? []),
  );
  // A nested row's guide line ends at the last of its family.
  const lastNestedRows = computed(() => {
    const nested = nestedRows();
    const last = new Set<string>();
    for (const group of groups())
      group.sessions.forEach((id, index) => {
        if (nested.has(id) && !nested.has(group.sessions[index + 1] ?? '')) last.add(id);
      });
    return last;
  });
  const groupsById = computed(() => new Map(groups().map((group) => [group.key, group])));
  const sessionGroupById = computed(() => {
    const map = new Map<string, UnifiedSidebarGroup>();
    for (const group of groups()) {
      for (const id of group.sessions) map.set(id, group);
    }
    return map;
  });
  const groupCreationCache = createSessionGroupCreationCache();
  cleanup(() => groupCreationCache.clear());
  const hostForRoot = async (targetRootId: string | null): Promise<Host> => {
    const fleet = props.fleet;
    if (
      !fleet ||
      targetRootId === null ||
      targetRootId === '' ||
      targetRootId === fleet.localRootId
    ) {
      return host;
    }
    const scopedApplication = await scopeRoot(targetRootId);
    return createHost(scopedApplication as unknown as UiHost);
  };
  const isGroupTargetRootOnline = (targetRootId: string | null): boolean => {
    const fleet = props.fleet;
    if (!fleet || targetRootId === null || targetRootId === '') return !props.connectionLost();
    if (fleet.localRootId !== null && targetRootId === fleet.localRootId) {
      return !props.connectionLost();
    }
    return isFleetRootConnected(targetRootId);
  };
  const createTargetRootId = (): string | null => {
    const fleet = props.fleet;
    if (!fleet) return null;
    return resolveCreateGroupTargetRoot({
      computerFilter: fleet.computerFilter(),
      localRootId: fleet.localRootId,
      activeRootId: fleet.activeRootId(),
      roots: fleet.roots(),
    });
  };
  const canCreateGroup = () => {
    const fleet = props.fleet;
    if (!fleet) return !props.connectionLost();
    const targetId = createTargetRootId();
    return targetId !== null && isGroupTargetRootOnline(targetId);
  };
  const reportMultiHostGroupSummary = (
    kind: 'rename' | 'delete',
    summary: MultiHostGroupMutationSummary,
  ) => {
    if (summary.offlineRootNames.length > 0) {
      toast.show({
        id: 'workbench.session-group-offline-skipped',
        tone: 'warning',
        message: tr(
          kind === 'rename'
            ? 'Renamed on online computers. Skipped offline: {computers}.'
            : 'Deleted on online computers. Skipped offline: {computers}.',
          { computers: summary.offlineRootNames.join(', ') },
        ),
      });
    }
    if (summary.failed.length > 0) {
      toast.show({
        id: 'workbench.session-group-partial-error',
        tone: 'danger',
        message: tr('Updated some computers, but failed on: {computers}.', {
          computers: summary.failed.map((item) => item.rootName).join(', '),
        }),
      });
    }
  };
  const canDragEntry = (entry: UnifiedSessionEntry): boolean => {
    if (
      entry.session.archived ||
      entry.session.kind !== 'agent' ||
      groupBusy() ||
      workspaceMoving()
    ) {
      return false;
    }
    if (entry.isLocal) return !props.connectionLost();
    return !entry.mirrored && isFleetRootConnected(entry.ref.rootId);
  };
  const resolveFolderGroup = (
    group: UnifiedSidebarGroup | undefined,
  ): ResolvedDropTarget | null => {
    if (
      !group ||
      group.pinned ||
      group.logicalGroup ||
      group.customGroup !== null ||
      group.key.startsWith('time:') ||
      group.key === 'ungrouped'
    ) {
      return null;
    }
    return { kind: 'folder', group, label: group.name };
  };
  const resolveDropTarget = (data: SessionDropTarget): ResolvedDropTarget | null => {
    if (data.kind === 'pin') return { kind: 'pin', label: tr('Pinned') };
    if (data.kind === 'unpin') return { kind: 'unpin', label: tr('Unpin') };
    if (data.kind === 'ungroup') return { kind: 'ungroup', label: tr('Ungrouped') };
    if (data.kind === 'group') {
      const target = groupsById().get(data.groupKey);
      return target?.logicalGroup
        ? {
            kind: 'group',
            groupKey: target.key,
            logicalGroup: target.logicalGroup,
            label: target.name,
          }
        : null;
    }
    if (data.kind === 'folder') {
      if (!showProjectsSection()) return null;
      return resolveFolderGroup(groupsById().get(data.groupKey));
    }
    const enclosing = sessionGroupById().get(data.sessionId);
    if (!enclosing) return null;
    if (enclosing.pinned) return { kind: 'pin', label: tr('Pinned') };
    if (sortByGroup()) {
      if (enclosing.logicalGroup) {
        return {
          kind: 'group',
          groupKey: enclosing.key,
          logicalGroup: enclosing.logicalGroup,
          label: enclosing.name,
        };
      }
      if (enclosing.key === 'ungrouped') return { kind: 'ungroup', label: tr('Ungrouped') };
      return null;
    }
    if (showProjectsSection()) {
      return resolveFolderGroup(enclosing);
    }
    return null;
  };
  const changeEntryPin = async (entry: UnifiedSessionEntry, kind: 'pin' | 'unpin') => {
    if (entry.isLocal) {
      await props.changeSession(
        { kind, session: sessionActionTarget(entry.session) },
        props.selected(),
      );
      return;
    }
    const scoped = await hostForRoot(entry.ref.rootId);
    await performSessionAction(
      async (method, input) =>
        unwrapControlReceipt(method, (await scoped.control(method, input)).reply),
      { kind, session: sessionActionTarget(entry.session) },
    );
    props.fleet?.catalog.refresh();
  };
  const runEntryGroupAssignment = (
    entry: UnifiedSessionEntry,
    targetGroup: LogicalSessionGroup | null,
    expandGroupKey: string | null,
    unpinFirst: boolean,
  ) => {
    void (async () => {
      groupBusyCount.set(groupBusyCount() + 1);
      try {
        if (unpinFirst && entry.session.pinned) {
          await changeEntryPin(entry, 'unpin');
        }
        const targetRootId = entry.ref.rootId;
        await assignSessionToLogicalGroup({
          targetRootId,
          sessionId: entry.ref.sessionId,
          targetGroup,
          existingRootGroups: groupsByRootMap().get(targetRootId) ?? [],
          hostForRoot: (id): Promise<GroupControlHost> => hostForRoot(id),
          creationCache: groupCreationCache,
        });
        if (expandGroupKey !== null && collapsed().has(expandGroupKey)) {
          const next = new Set(collapsed());
          next.delete(expandGroupKey);
          collapsed.set(next);
        }
      } catch (reason) {
        toast.show({
          id: 'workbench.session-group-error',
          tone: 'danger',
          message: renderText(errorText(reason, 'Could not update the conversation group.')),
        });
      } finally {
        if (alive) groupBusyCount.set(Math.max(0, groupBusyCount() - 1));
      }
    })();
  };
  const moveRemoteEntryWorkspace = async (
    entry: UnifiedSessionEntry,
    path: string,
    unpin: boolean,
  ): Promise<boolean> => {
    const scoped = await hostForRoot(entry.ref.rootId);
    let workspaceChanged = false;
    try {
      const expectedRevision =
        entry.session.revision ??
        (await scoped.query('agent', 'observe', { sessionId: entry.ref.sessionId })).session
          .revision;
      const reply = await scoped.control('changeSessionWorkspace', {
        sessionId: entry.ref.sessionId,
        expectedRevision,
        path,
      });
      const result: import('../../../../packages/plugin-sdk/src/index.js').ServiceMethods['agent']['changeSessionWorkspace']['output'] =
        unwrapControlReceipt('changeSessionWorkspace', reply.reply);
      if (result.kind === 'revision_conflict') {
        props.fleet?.catalog.refresh();
        throw new SessionRevisionConflict();
      }
      if (result.kind === 'rejected') {
        switch (result.reason) {
          case 'busy':
            throw new UiError(
              'Stop the current run and clear any queued messages before changing workspaces.',
            );
          case 'workspace_unavailable':
            throw new UiError('The selected workspace is unavailable. Choose another folder.');
          default:
            throw new UiError(
              'Could not change the workspace. Reopen the conversation and try again.',
            );
        }
      }
      workspaceChanged = true;
      if (unpin && entry.session.pinned && alive) {
        const observed = await scoped.query('agent', 'observe', {
          sessionId: entry.ref.sessionId,
        });
        if (alive && observed.session.pinned) {
          await performSessionAction(
            async (method, input) =>
              unwrapControlReceipt(method, (await scoped.control(method, input)).reply),
            { kind: 'unpin', session: sessionActionTarget(observed.session) },
          );
        }
      }
      return true;
    } finally {
      if (workspaceChanged && alive) {
        props.fleet?.catalog.refresh();
      }
    }
  };
  const runEntryWorkspaceMove = (entry: UnifiedSessionEntry, target: FolderDropTarget) => {
    const showWorkspaceError = (reason: unknown) => {
      const message = renderText(
        errorText(reason, 'Could not change the workspace. Reopen the conversation and try again.'),
      );
      if (message) {
        toast.show({
          id: 'workbench.session-workspace-error',
          tone: 'danger',
          message,
        });
      }
    };
    const expandTarget = () => {
      if (alive && collapsed().has(target.groupKey)) {
        const next = new Set(collapsed());
        next.delete(target.groupKey);
        collapsed.set(next);
      }
    };
    if (sessionBelongsToFolder(entry.session, target)) {
      if (!entry.session.pinned) return;
      void (async () => {
        workspaceMoveCount.set(workspaceMoveCount() + 1);
        try {
          await changeEntryPin(entry, 'unpin');
          expandTarget();
        } catch (reason) {
          showWorkspaceError(reason);
        } finally {
          if (alive) workspaceMoveCount.set(Math.max(0, workspaceMoveCount() - 1));
        }
      })();
      return;
    }
    if (entry.isLocal && !props.changeSessionWorkspace) return;
    void (async () => {
      workspaceMoveCount.set(workspaceMoveCount() + 1);
      try {
        const moved = entry.isLocal
          ? await props.changeSessionWorkspace!(sessionActionTarget(entry.session), target.path, {
              unpin: entry.session.pinned,
            })
          : await moveRemoteEntryWorkspace(entry, target.path, entry.session.pinned);
        if (moved) expandTarget();
      } catch (reason) {
        showWorkspaceError(reason);
      } finally {
        if (alive) workspaceMoveCount.set(Math.max(0, workspaceMoveCount() - 1));
      }
    })();
  };
  const sessionDrop = createDropSession<UnifiedSessionEntry, SessionDropTarget>({
    canDrop: (entry, target) => {
      if (!canDragEntry(entry)) return false;
      const resolved = resolveDropTarget(target.data);
      if (!resolved) return false;
      if (resolved.kind === 'pin') return !entry.session.pinned;
      if (resolved.kind === 'unpin') return entry.session.pinned;
      if (resolved.kind === 'group') {
        const currentGid = entry.session.groupId ?? null;
        const alreadyInGroup =
          currentGid !== null &&
          resolved.logicalGroup.backing.some(
            (b) => b.rootId === entry.ref.rootId && b.groupId === currentGid,
          );
        return entry.session.pinned || !alreadyInGroup;
      }
      if (resolved.kind === 'folder') {
        const folderTarget = folderDropTargetForRoot(
          resolved.group,
          entry.isLocal,
          entry.ref.rootId,
        );
        if (!folderTarget) return false;
        const canChangeWorkspace = entry.isLocal
          ? Boolean(props.changeSessionWorkspace)
          : !entry.mirrored && isFleetRootConnected(entry.ref.rootId);
        return canDropSessionOnFolder(entry.session, folderTarget, canChangeWorkspace);
      }
      return entry.session.pinned || Boolean(entry.session.groupId);
    },
    onHoverDwell: (target) => {
      const resolved = resolveDropTarget(target.data);
      const key =
        resolved?.kind === 'group'
          ? resolved.groupKey
          : resolved?.kind === 'folder'
            ? resolved.group.key
            : null;
      if (!key || !collapsed().has(key)) return false;
      const next = new Set(collapsed());
      next.delete(key);
      collapsed.set(next);
      return true;
    },
    onDrop: (entry, target) => {
      const resolved = resolveDropTarget(target.data);
      if (!resolved) return;
      if (resolved.kind === 'pin' || resolved.kind === 'unpin') {
        void changeEntryPin(entry, resolved.kind).catch((reason) => {
          toast.show({
            id: 'workbench.session-group-error',
            tone: 'danger',
            message: renderText(errorText(reason, 'Could not update the conversation.')),
          });
        });
        return;
      }
      if (resolved.kind === 'group') {
        runEntryGroupAssignment(
          entry,
          resolved.logicalGroup,
          resolved.groupKey,
          entry.session.pinned,
        );
        return;
      }
      if (resolved.kind === 'folder') {
        const folderTarget = folderDropTargetForRoot(
          resolved.group,
          entry.isLocal,
          entry.ref.rootId,
        );
        if (folderTarget) runEntryWorkspaceMove(entry, folderTarget);
        return;
      }
      runEntryGroupAssignment(entry, null, null, entry.session.pinned);
    },
  });
  effect(() => {
    const active = sessionDrop.state();
    draggingGroupedSession.set(Boolean(active?.item.session.groupId));
  });
  holdSidebarHover(
    () => addingProject() || Boolean(props.projectActionBusy?.()) || sessionDrop.state() !== null,
  );
  const isDropTargetHovered = (id: string) => sessionDrop.hoveredTargetId() === id;
  const activeResolvedDropTarget = computed(() => {
    const target = sessionDrop.state()?.target;
    return target ? resolveDropTarget(target.data) : null;
  });
  const hoveredCustomGroupKey = () => {
    const resolved = activeResolvedDropTarget();
    return resolved?.kind === 'group' ? resolved.groupKey : null;
  };
  const hoveredFolderKey = () => {
    const resolved = activeResolvedDropTarget();
    return resolved?.kind === 'folder' ? resolved.group.key : null;
  };
  const hoveredUngrouped = () => activeResolvedDropTarget()?.kind === 'ungroup';
  const renderedSessionIds = computed(() =>
    platform.idiom === 'terminal'
      ? new Set(visibleSessions().map((session) => session.id))
      : new Set(groups().flatMap((group) => group.sessions)),
  );
  // Highlight the open conversation only when it actually has a rendered row;
  // otherwise highlight its visible root without inserting a row.
  const highlightedId = computed(() => {
    if (automationsSelected()) return null;
    const fleet = props.fleet;
    const selectedRef = fleet?.selectedRef() ?? null;
    const rendered = renderedSessionIds();
    if (selectedRef && (fleet?.localRootId === null || selectedRef.rootId !== fleet?.localRootId)) {
      const rKey = remoteRowKey(selectedRef);
      return rendered.has(rKey) ? rKey : null;
    }
    const id = props.selected();
    if (!id) return null;
    if (rendered.has(id)) return id;
    const root = props.selectedRoot?.() ?? null;
    return root && rendered.has(root) ? root : null;
  });
  const rowIds = computed(() => {
    if (platform.idiom === 'terminal') {
      return choosingWorkspace()
        ? [...scopes().map((scope) => scope.id), 'action:add-project']
        : visibleSessions().map((session) => session.id);
    }
    const items: string[] = [];
    const includeProjectsSection = showProjectsSection();
    const includeGroupsSection = showGroupsSection();
    const hasCustomGroups = groups().some((group) => Boolean(group.customGroup));
    let projectsSectionInserted = false;
    let groupsSectionInserted = false;
    for (const group of groups()) {
      if (includeProjectsSection && !group.pinned && !projectsSectionInserted) {
        items.push('section:projects');
        projectsSectionInserted = true;
      }
      if (includeGroupsSection && !group.pinned && !groupsSectionInserted) {
        items.push('section:groups');
        if (
          !hasCustomGroups &&
          allSessionGroupsLoaded() &&
          !browser.loading() &&
          !browser.error() &&
          !activeSessionGroupsError()
        ) {
          items.push('empty:groups');
        }
        groupsSectionInserted = true;
      }
      const heading = `group:${group.key}`;
      if (collapsed().has(group.key)) {
        items.push(heading);
        continue;
      }
      const all = group.sessions;
      const limit = projectSessionLimit(group);
      const keep = unreadIds();
      const collapsedSessions = withinLimit(group, all, limit, keep);
      const more = collapsedSessions.length < all.length;
      const sessions = !more || expanded().has(group.key) ? all : collapsedSessions;
      items.push(heading, ...sessions, ...(more ? [`show-more:${group.key}`] : []));
    }
    if (items.length === 0 && browser.loading()) return items;
    if (includeProjectsSection && !projectsSectionInserted) {
      items.push('section:projects');
      if (!browser.loading() && !browser.hasMore() && !browser.error() && !browser.projectError())
        items.push('empty:projects');
    }
    if (includeGroupsSection && !groupsSectionInserted) {
      items.push('section:groups');
      if (
        !hasCustomGroups &&
        allSessionGroupsLoaded() &&
        !browser.loading() &&
        !browser.error() &&
        !activeSessionGroupsError()
      )
        items.push('empty:groups');
    }
    return items;
  });
  const toggleGroup = (key: string) => {
    const next = new Set(collapsed());
    if (!next.delete(key)) next.add(key);
    collapsed.set(next);
  };
  const toggleProjectSessions = (key: string) => {
    const next = new Set(expanded());
    if (!next.delete(key)) next.add(key);
    expanded.set(next);
  };
  const showLoadingMore = delayed(() => browser.loading() && rowIds().length > 0, LOADING_DELAY_MS);
  let selectSequence = 0;
  const select = async ({ id }: { id: string; origin: string | null }) => {
    if (!alive) return;
    const sequence = ++selectSequence;
    const origin = props.selected();
    const bubble = nestedRows().has(id) ? (sessionsById().get(id) ?? null) : null;
    const result = await props.selectSession(id, origin);
    if (!alive || sequence !== selectSequence || result === 'superseded') return;
    if (result === true) props.onSelectBubble?.(bubble);
    // In Desktop docked mode the conversation stays visible and reports draft blocks directly.
    if (result === false && id !== origin && props.selected() === origin && !props.docked()) {
      toast.show({
        id: 'workbench.draft-not-ready',
        tone: 'warning',
        message: renderText(
          message(
            'The draft is not ready to save. Return to the conversation to check its status.',
          ),
        ),
        actions: [{ label: tr('Return to draft'), primary: true, onPress: props.close }],
      });
    }
  };
  const openActions = (target: {
    session: SessionActionTarget;
    origin: string | null;
    action: SessionMenuAction;
  }) => {
    if (!alive) return;
    const latest = sessionsById().get(target.session.id);
    if (!latest) return;
    actions.set({
      ...target,
      origin: props.selected(),
      session: sessionActionTarget(latest),
    });
  };
  const closeActions = () => {
    batch(() => {
      actions.set(null);
    });
  };
  effect(() => {
    const target = actions();
    if (target && props.selected() !== target.origin) closeActions();
  });
  const chooseFilter = (filter: 'all' | 'archived' | 'needs_you') => {
    browser.setFilter(filter);
    list?.scrollToIndex({ index: 0, animated: false });
  };
  const chooseScope = (scope: BrowserScope) => {
    if (!alive) return;
    batch(() => {
      browser.setScope(scope);
      choosingWorkspace.set(false);
    });
    list?.scrollToIndex({ index: 0, animated: false });
    navigationTarget?.focus();
  };
  const escape = () => {
    if (actions() || moreFeaturesOpen()) return;
    if (choosingWorkspace()) {
      choosingWorkspace.set(false);
      navigationTarget?.focus();
    } else props.close();
  };
  const focusBrowser = () => {
    if (!props.focusRequest() || !navigationTarget) return;
    choosingWorkspace.set(false);
    navigationTarget.focus();
    props.focusHandled();
  };
  effect(() => {
    if (props.focusRequest()) untracked(focusBrowser);
  });
  // Automatically load additional pages driven by visible-row progress and active paging
  // demand (scroll-to-end or underfilled viewport) so large collapsed/capped projects never
  // stall NSH List's onLoadMore on an unchanged row count.
  effect(() => {
    if (!sortByGroup()) return;
    const releaseLocal = browser.acquireGroupedSessions();
    const releaseRemote = props.fleet?.catalog.acquireGroupedSessions();
    return () => {
      releaseLocal();
      releaseRemote?.();
    };
  });
  effect(() => {
    const fleet = props.fleet;
    if (!fleet) return;
    fleet.catalog.setFilter(browser.filter());
    fleet.catalog.setComputerFilter(fleet.computerFilter());
    if (fleet.localRootId !== null) fleet.catalog.setLocalSessions(browser.sessions());
  });
  const endRequest = signal<AutoLoadRequest<string> | null>(null);
  const useFleetPaging = () =>
    Boolean(props.fleet) && (hasMultipleComputers() || props.fleet?.localRootId === null);
  const pagingContextKey = () =>
    `${browser.scope()}:${browser.filter()}:${props.fleet?.computerFilter() ?? ''}`;
  const loadMore = () => {
    if (!choosingWorkspace()) {
      endRequest.set({
        startVisibleRows: rowIds().length,
        contextKey: pagingContextKey(),
        pagesWithoutProgress: 0,
      });
    }
  };
  effect(() => {
    const requested = endRequest();
    const fleetMerged = useFleetPaging() ? props.fleet!.catalog.merged() : null;
    const fleetHasMore = fleetMerged !== null && fleetMerged.hasMore;
    const fleetLoading =
      fleetMerged !== null && (fleetMerged.loading || fleetMerged.waitingFor !== null);
    const step = evaluateAutoLoad({
      request: requested,
      contextKey: pagingContextKey(),
      visibleRows: rowIds().length,
      viewportRows: Math.ceil(viewportHeight() / rowHeight()),
      hasMore: browser.hasMore() || fleetHasMore,
      loading: browser.loading() || fleetLoading,
      blocked: choosingWorkspace() || Boolean(browser.error()),
    });
    if (step.kind === 'clear') {
      endRequest.set(null);
      return;
    }
    if (step.kind === 'start') {
      endRequest.set(step.next);
      return;
    }
    if (step.kind === 'fetch' && requested) {
      const fetchLocal = browser.hasMore();
      const fetchFleet = fleetHasMore && props.fleet !== undefined;
      if (fetchFleet) props.fleet!.catalog.more();
      if (fetchLocal) {
        void browser.loadMore().then((result) => {
          if (!alive || endRequest() !== requested) return;
          if (result === 'complete' && !fetchFleet) {
            endRequest.set(null);
          } else if (result === 'advanced') {
            endRequest.set({
              ...requested,
              pagesWithoutProgress: requested.pagesWithoutProgress + 1,
            });
          }
        });
      } else if (fetchFleet) {
        endRequest.set({
          ...requested,
          pagesWithoutProgress: requested.pagesWithoutProgress + 1,
        });
      }
    }
  });
  const createWorkspace = ({
    workspace,
    origin,
    label,
  }: {
    workspace: BrowserWorkspace;
    origin: string | null;
    label: string;
  }) => {
    if (alive && props.selected() === origin && !props.switching())
      void props.create(workspace, origin, label);
  };
  const toggleScopes = () => {
    choosingWorkspace.set(!choosingWorkspace());
  };
  const refresh = () => {
    void browser.refresh();
  };
  const showBotNav = () =>
    (props.openBot !== undefined || props.fleet?.openBotOn !== undefined) &&
    (platform.idiom === 'terminal' ||
      sidebarPreferences.isPinned('bot') ||
      botSelected() ||
      botUnread() ||
      botOpenChoiceCount() > 0 ||
      activeBotWorkers().length > 0);
  const showAutomationsNav = () =>
    (props.openAutomations !== undefined || props.fleet?.openAutomationsOn !== undefined) &&
    (platform.idiom === 'terminal' ||
      sidebarPreferences.isPinned('automations') ||
      automationsSelected());
  const showRoomsNav = () =>
    props.openRooms !== undefined &&
    (platform.idiom === 'terminal' || sidebarPreferences.isPinned('rooms'));
  const roomsSwitch = () =>
    platform.idiom !== 'terminal' && props.modeSwitch !== undefined && showRoomsNav();

  const optionalFeatures = computed<
    Array<{
      id: SidebarFeature;
      icon: 'baka' | 'activity' | 'rooms' | 'globe';
      label: string;
      disabled: boolean;
      open(): void;
    }>
  >(() => [
    ...(props.openBot !== undefined || props.fleet?.openBotOn !== undefined
      ? [
          {
            id: 'bot' as const,
            icon: 'baka' as const,
            label: tr('Baka'),
            disabled: props.switching(),
            open: () => {
              setMoreFeaturesOpen(false);
              openBotNav(props.selected());
            },
          },
        ]
      : []),
    ...(props.openAutomations !== undefined || props.fleet?.openAutomationsOn !== undefined
      ? [
          {
            id: 'automations' as const,
            icon: 'activity' as const,
            label: tr('Automations'),
            disabled: props.connectionLost(),
            open: () => {
              setMoreFeaturesOpen(false);
              openAutomationsNav();
            },
          },
        ]
      : []),
    ...(props.openRooms !== undefined
      ? [
          {
            id: 'rooms' as const,
            icon: 'rooms' as const,
            label: tr('Rooms'),
            disabled: false,
            open: () => {
              setMoreFeaturesOpen(false);
              props.openRooms?.();
            },
          },
        ]
      : []),
  ]);
  return (
    <View
      ref={(node) => {
        props.attach(node);
      }}
      onFocusIn={() => {
        rootFocused.set(true);
        props.onFocusChange?.(true);
      }}
      onFocusOut={() => {
        rootFocused.set(false);
        props.onFocusChange?.(false);
      }}
      style={{
        flex: 1,
        minHeight: 0,
        backgroundColor: C.chrome,
        padding: sidebarPadding,
        paddingTop: sidebarTopInset(),
        gap: 8,
      }}
    >
      <If when={platform.idiom === 'terminal'}>
        <View
          style={{
            height: compact() ? 32 : 40,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Image src={logo} style={[{ width: 24, height: 24 }, { objectFit: 'contain' }]} />
          <Text
            style={{ color: C.text, ...bodyTextStyle, fontWeight: fontWeights.medium, flex: 1 }}
          >
            Maka
          </Text>
        </View>
      </If>
      <If when={inlineSidebarTitle()}>
        <View desktop={windowDrag} style={{ height: TITLE_BAR_HEIGHT, flexShrink: 0 }} />
      </If>
      <If when={roomsSwitch()}>{props.modeSwitch?.()}</If>
      <View style={{ gap: platform.idiom === 'terminal' ? 8 : 2 }}>
        <Button
          accessibilityLabel={tr('New conversation')}
          ref={(node) => {
            if (platform.idiom === 'terminal') return;
            navigationTarget = node;
            focusBrowser();
          }}
          disabled={props.switching()}
          onPress={() => {
            const fleet = props.fleet;
            if (fleet) {
              const filter = fleet.computerFilter();
              if (
                filter &&
                (filter !== fleet.localRootId || fleet.activeRootId() !== fleet.localRootId)
              ) {
                fleet.newConversationOn(filter);
                return;
              }
              const connectedRoots = fleet
                .roots()
                .filter((r) => r.connected && r.endpoints.includes('agent'));
              if (filter === null && (connectedRoots.length > 1 || fleet.localRootId === null)) {
                fleet.newConversationMulti();
                return;
              }
            }
            inputAction(props.newConversation, props.selected())();
          }}
          style={{
            // On the desktop a raised control a step out of the sidebar; its ring is drawn, so
            // its icon stays on the rows' lane.
            ...raisedControlStyle(),
            borderRadius: radius(CONTROL_RADIUS),
            paddingHorizontal: 8,
            minHeight: navigationRowHeight(),
            height: navigationRowHeight(),
            flexDirection: 'row',
            gap: 8,
            paddingVertical: 0,
            alignItems: 'center',
          }}
          hoverStyle={
            platform.idiom === 'terminal'
              ? { backgroundColor: C.pressed }
              : { backgroundColor: layered(C.sheet, 'quiet') }
          }
          activeStyle={
            platform.idiom === 'terminal'
              ? { backgroundColor: C.pressed }
              : { backgroundColor: layered(C.sheet, 'press') }
          }
          focusStyle={
            platform.idiom === 'terminal' ? { backgroundColor: C.pressed } : quietFocusStyle()
          }
          disabledStyle={controlDisabledStyle}
        >
          <Icon name="squarePen" size={sidebarIconSize()} color={C.secondary} />
          <Text
            style={[
              { color: navText(), fontSize: fontSizes.secondary, flex: 1, minWidth: 0 },
              { numberOfLines: 1, textOverflow: 'ellipsis' },
            ]}
          >
            {tr('New conversation')}
          </Text>
        </Button>
        <If when={platform.idiom === 'terminal'}>
          <Button
            accessibilityLabel={tr('Choose workspace scope')}
            ref={(node) => {
              navigationTarget = node;
              focusBrowser();
            }}
            onPress={inputAction(toggleScopes, null)}
            style={{ ...controlStyle(), flexDirection: 'row', alignItems: 'center', gap: 8 }}
            hoverStyle={{ backgroundColor: C.raised }}
            activeStyle={{ backgroundColor: C.pressed }}
            focusStyle={{ backgroundColor: C.pressed }}
          >
            <Icon name="folder" color={C.secondary} />
            <Text
              style={[
                { color: C.secondary, flex: 1, fontSize: fontSizes.secondary },
                { numberOfLines: 1 },
              ]}
            >
              {scopeLabel()}
            </Text>
            <Icon name="down" color={C.secondary} />
          </Button>
        </If>
        <Button
          accessibilityLabel={tr('Search conversations')}
          tooltip={textTooltip(() => `${tr('Search conversations')} · ${keymap.label('mod+o')}`)}
          onPress={inputAction(props.search, props.selected())}
          style={{
            ...controlStyle(),
            flexDirection: 'row',
            alignItems: 'center',
            paddingHorizontal: 8,
            paddingVertical: 0,
            gap: 8,
            minHeight: navigationRowHeight(),
            height: navigationRowHeight(),
            backgroundColor: platform.idiom === 'terminal' ? C.background : 'transparent',
            borderRadius: radius(CONTROL_RADIUS),
          }}
          surface="subtle"
          focusStyle={platform.idiom === 'terminal' ? controlFocusStyle() : quietFocusStyle()}
        >
          <Icon name="search" size={sidebarIconSize()} color={C.secondary} />
          <If
            when={platform.idiom === 'terminal'}
            else={
              <Text
                style={[
                  { color: navText(), flex: 1, fontSize: fontSizes.secondary },
                  { numberOfLines: 1 },
                ]}
              >
                {tr('Search conversations')}
              </Text>
            }
          >
            <Text
              style={[
                { color: C.muted, flex: 1, fontSize: fontSizes.secondary },
                { numberOfLines: 1 },
              ]}
            >
              {tr('Search titles and messages…')}
            </Text>
          </If>
        </Button>
        <If when={showBotNav()}>
          <Button
            accessibilityLabel={tr('Baka')}
            accessibilityState={{ current: botSelected() ? 'page' : undefined }}
            disabled={props.switching()}
            onPress={inputAction((origin: string | null) => openBotNav(origin), props.selected())}
            style={{
              ...(!botSelected()
                ? { backgroundColor: 'transparent' }
                : platform.idiom === 'terminal'
                  ? { backgroundColor: C.line }
                  : sidebarSelectedRowStyle()),
              height: navigationRowHeight(),
              flexDirection: 'row',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 0,
              alignItems: 'center',
              borderRadius: radius(CONTROL_RADIUS),
            }}
            surface={botSelected() && sidebarSelectedUsesSheet() ? 'filled' : 'subtle'}
            fill={C.sheet}
            focusStyle={
              platform.idiom === 'terminal' ? { backgroundColor: C.pressed } : quietFocusStyle()
            }
            disabledStyle={controlDisabledStyle}
          >
            <Icon
              name="baka"
              size={sidebarIconSize()}
              color={botSelected() ? C.text : C.secondary}
              filled={botSelected()}
            />
            <Text style={[selectedNavText(botSelected()), { flex: 1 }]}>{tr('Baka')}</Text>
            <If
              when={botOpenChoiceCount() > 0}
              else={
                <If when={botUnread()}>
                  <View
                    style={{
                      width: 6,
                      height: 6,
                      borderRadius: 3,
                      backgroundColor: C.accent,
                      flexShrink: 0,
                    }}
                  />
                </If>
              }
            >
              <View
                style={{
                  minWidth: 18,
                  height: 18,
                  paddingHorizontal: 5,
                  borderRadius: 9,
                  backgroundColor: C.warning,
                  alignItems: 'center',
                  justifyContent: 'center',
                  flexShrink: 0,
                }}
              >
                <Text
                  style={{
                    color: C.onAction,
                    fontSize: 11,
                    fontWeight: fontWeights.semibold,
                    lineHeight: 14,
                  }}
                >
                  {String(botOpenChoiceCount())}
                </Text>
              </View>
            </If>
          </Button>
          <Each of={shownBotWorkers()} key={(worker) => worker.key}>
            {(worker) => (
              <View style={{ height: navigationRowHeight(), paddingStart: nestInset }}>
                <GuideLine
                  last={() =>
                    moreBotWorkers() === 0 && shownBotWorkers().at(-1)?.key === worker().key
                  }
                  height={navigationRowHeight}
                />
                <Button
                  accessibilityLabel={tr('Open conversation {title}', {
                    title: worker().title || tr('Untitled conversation'),
                  })}
                  selected={isBotWorkerSelected(worker())}
                  accessibilityState={{
                    current: isBotWorkerSelected(worker()) ? 'page' : undefined,
                  }}
                  onPress={() => {
                    const current = worker();
                    if (
                      props.fleet &&
                      current.rootId !== null &&
                      current.rootId !== props.fleet.localRootId
                    ) {
                      props.fleet.openSession({
                        rootId: current.rootId,
                        sessionId: current.sessionId,
                        kind: 'agent',
                      });
                      return;
                    }
                    select({ id: current.sessionId, origin: props.selected() });
                  }}
                  style={{
                    flex: 1,
                    flexDirection: 'row',
                    alignItems: 'center',
                    gap: 6,
                    paddingHorizontal: 8,
                    borderRadius: radius(CONTROL_RADIUS),
                    ...(isBotWorkerSelected(worker())
                      ? sidebarSelectedRowStyle()
                      : { backgroundColor: 'transparent' }),
                  }}
                  surface={
                    isBotWorkerSelected(worker()) && sidebarSelectedUsesSheet()
                      ? 'filled'
                      : 'subtle'
                  }
                  fill={C.sheet}
                  focusStyle={quietFocusStyle()}
                  disabledStyle={controlDisabledStyle}
                >
                  <Text
                    style={[
                      { color: navText(), fontSize: fontSizes.secondary, flex: 1, minWidth: 0 },
                      { numberOfLines: 1 },
                    ]}
                  >
                    {worker().title || tr('Untitled conversation')}
                  </Text>
                  <If when={worker().computerLabel !== null}>
                    <Text
                      style={[
                        { ...captionTextStyle, color: C.muted, flexShrink: 0, maxWidth: 84 },
                        { numberOfLines: 1, textOverflow: 'ellipsis' },
                      ]}
                    >
                      {worker().computerLabel!}
                    </Text>
                  </If>
                  <Text
                    style={{
                      ...captionTextStyle,
                      color: worker().activity === 'waiting' ? C.accentText : C.muted,
                    }}
                  >
                    {worker().activity === 'idle' ? '' : sessionStatusCaption[worker().activity]}
                  </Text>
                </Button>
              </View>
            )}
          </Each>
          <If when={moreBotWorkers() > 0}>
            <View style={{ height: navigationRowHeight(), paddingStart: nestInset }}>
              <GuideLine last={() => true} height={navigationRowHeight} />
              <Button
                accessibilityLabel={tr('{count} more in Baka', { count: moreBotWorkers() })}
                disabled={props.switching()}
                onPress={inputAction(
                  (origin: string | null) => openBotNav(origin),
                  props.selected(),
                )}
                style={{
                  flex: 1,
                  justifyContent: 'center',
                  paddingHorizontal: 8,
                  borderRadius: radius(CONTROL_RADIUS),
                }}
                surface="subtle"
                focusStyle={quietFocusStyle()}
              >
                <Text style={{ ...captionTextStyle, color: C.muted }}>
                  {tr('workspace.more_count', { count: moreBotWorkers() })}
                </Text>
              </Button>
            </View>
          </If>
        </If>
        <If when={showAutomationsNav()}>
          <Button
            accessibilityLabel={tr('Automations')}
            selected={automationsSelected()}
            accessibilityState={{ current: automationsSelected() ? 'page' : undefined }}
            disabled={props.connectionLost()}
            onPress={openAutomationsNav}
            style={{
              ...(!automationsSelected()
                ? { backgroundColor: 'transparent' }
                : platform.idiom === 'terminal'
                  ? { backgroundColor: C.line }
                  : sidebarSelectedRowStyle()),
              height: navigationRowHeight(),
              flexDirection: 'row',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 0,
              alignItems: 'center',
              borderRadius: radius(CONTROL_RADIUS),
            }}
            surface={automationsSelected() && sidebarSelectedUsesSheet() ? 'filled' : 'subtle'}
            fill={C.sheet}
            focusStyle={
              platform.idiom === 'terminal' ? { backgroundColor: C.pressed } : quietFocusStyle()
            }
            disabledStyle={controlDisabledStyle}
          >
            <Icon
              name="activity"
              size={sidebarIconSize()}
              color={automationsSelected() ? C.text : C.secondary}
              filled={automationsSelected()}
            />
            <Text style={{ ...selectedNavText(automationsSelected()), flex: 1 }}>
              {tr('Automations')}
            </Text>
          </Button>
        </If>
        <If when={showRoomsNav() && !roomsSwitch()}>
          <Button
            accessibilityLabel={tr('Rooms')}
            onPress={() => props.openRooms?.()}
            style={{
              ...controlStyle(),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 0,
              minHeight: navigationRowHeight(),
              height: navigationRowHeight(),
              borderRadius: radius(CONTROL_RADIUS),
            }}
            surface="subtle"
            focusStyle={quietFocusStyle()}
            disabledStyle={controlDisabledStyle}
          >
            <Icon name="rooms" size={sidebarIconSize()} color={C.secondary} />
            <Text style={{ color: navText(), flex: 1, fontSize: fontSizes.secondary }}>
              {tr('Rooms')}
            </Text>
          </Button>
        </If>

        <If when={platform.idiom === 'terminal' && browser.filter() !== 'archived'}>
          <Button
            accessibilityLabel={tr('Waiting for you')}
            selected={browser.filter() === 'needs_you'}
            onPress={inputAction(
              chooseFilter,
              browser.filter() === 'needs_you' ? 'all' : 'needs_you',
            )}
            style={{
              ...controlStyle(),
              flexDirection: 'row',
              alignItems: 'center',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 0,
              minHeight: navigationRowHeight(),
              height: navigationRowHeight(),
              borderRadius: radius(CONTROL_RADIUS),
            }}
            selectedStyle={{ backgroundColor: C.raised }}
            focusStyle={controlFocusStyle()}
          >
            <Icon
              name="inbox"
              size={sidebarIconSize()}
              color={browser.filter() === 'needs_you' ? C.text : C.secondary}
              filled={browser.filter() === 'needs_you'}
            />
            <Text style={{ ...selectedNavText(browser.filter() === 'needs_you'), flex: 1 }}>
              {tr('Waiting for you')}
            </Text>
            <Text style={{ color: C.secondary }}>{browser.needsYouCount()}</Text>
          </Button>
        </If>
        <If when={platform.idiom !== 'terminal'}>
          <Popover
            open={moreFeaturesOpen()}
            onOpenChange={({ open }) => setMoreFeaturesOpen(open)}
            align="start"
            offset={4}
            margin={8}
            popupStyle={{
              ...floatingStyle(),
              width: 232,
              padding: 4,
              gap: 2,
            }}
            trigger={
              <Button
                accessibilityLabel={tr('More features')}
                selected={moreFeaturesOpen()}
                style={{
                  ...controlStyle(),
                  flexDirection: 'row',
                  alignItems: 'center',
                  gap: 8,
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  minHeight: navigationRowHeight(),
                  height: navigationRowHeight(),
                  borderRadius: radius(CONTROL_RADIUS),
                }}
                selectedStyle={{ backgroundColor: stateLayer('selected') }}
                surface="subtle"
                focusStyle={quietFocusStyle()}
              >
                <Icon name="mosaic" size={sidebarIconSize()} color={C.muted} />
                <Text style={{ color: C.muted, flex: 1, fontSize: fontSizes.secondary }}>
                  {tr('More features')}
                </Text>
              </Button>
            }
          >
            <Text
              style={{
                ...sectionHeaderTextStyle(),
                paddingHorizontal: 8,
                paddingVertical: 6,
              }}
            >
              {tr('Sidebar features')}
            </Text>
            <Each of={optionalFeatures()} key={(item) => item.id}>
              {(item) => (
                <View style={{ flexDirection: 'row', alignItems: 'center', height: 32 }}>
                  <Button
                    accessibilityLabel={item().label}
                    disabled={item().disabled}
                    onPress={() => item().open()}
                    style={{
                      flex: 1,
                      minWidth: 0,
                      height: 32,
                      flexDirection: 'row',
                      alignItems: 'center',
                      gap: 8,
                      paddingHorizontal: 8,
                      borderRadius: radius(8),
                    }}
                    focusStyle={{ backgroundColor: stateLayer('hover') }}
                    disabledStyle={controlDisabledStyle}
                  >
                    <Icon name={item().icon} color={C.secondary} />
                    <Text
                      style={[
                        { color: C.text, flex: 1, fontSize: fontSizes.body },
                        { numberOfLines: 1 },
                      ]}
                    >
                      {item().label}
                    </Text>
                  </Button>
                  <Switch
                    accessibilityLabel={tr('Show {name} in sidebar', { name: item().label })}
                    checked={sidebarPreferences.isPinned(item().id)}
                    onChange={() => sidebarPreferences.toggleFeature(item().id)}
                    style={{
                      height: 32,
                      paddingHorizontal: 8,
                      alignItems: 'center',
                      justifyContent: 'center',
                      borderRadius: radius(8),
                    }}
                    trackClass="w-[32px] h-[16px] p-[3px] flex-row items-center checked:justify-end"
                    trackStyle={{
                      borderRadius: radius(PILL),
                      backgroundColor: sidebarPreferences.isPinned(item().id)
                        ? C.accent
                        : C.pressed,
                    }}
                    thumbClass="size-[10px]"
                    thumbStyle={{
                      borderRadius: Math.max(0, radius(PILL) - 3),
                      backgroundColor: sidebarPreferences.isPinned(item().id)
                        ? C.onAccent
                        : C.secondary,
                    }}
                    hoverStyle={{ backgroundColor: stateLayer('hover') }}
                    focusStyle={{ backgroundColor: stateLayer('hover') }}
                  />
                </View>
              )}
            </Each>
          </Popover>
        </If>
      </View>
      <If when={platform.idiom !== 'terminal' && browser.filter() !== 'archived'}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            minHeight: 32,
            marginTop: 8,
            gap: 4,
          }}
        >
          <ConversationSortSwitch
            value={sidebarPreferences.sortMode()}
            onChange={(mode) => sidebarPreferences.setSortMode(mode)}
          />
          <View style={{ flex: 1, minWidth: 4 }} />
          <If when={canMarkAllRead()}>
            <Button
              accessibilityLabel={tr('Mark all as read')}
              tooltip={textTooltip(() => tr('Mark all as read'))}
              disabled={
                isMarkingRead() ||
                ((multiComputerUnread()?.includeLocal ?? true) && props.connectionLost())
              }
              onPress={handleMarkAllRead}
              style={{
                width: 28,
                height: 28,
                flexShrink: 0,
                alignItems: 'center',
                justifyContent: 'center',
                borderRadius: radius(8),
              }}
              surface="subtle"
              focusStyle={quietFocusStyle()}
              disabledStyle={controlDisabledStyle}
            >
              <If when={isMarkingRead()} else={<Icon name="doneAll" size={15} color={C.muted} />}>
                <LoadingIndicator size={12} label={tr('Mark all as read')} />
              </If>
            </Button>
          </If>
          <If
            when={
              props.fleet !== undefined &&
              (hasMultipleComputers() ||
                props.fleet.localRootId === null ||
                props.fleet.computerFilter() !== null)
            }
          >
            <ComputerFilterPopover fleet={props.fleet!} />
          </If>
        </View>
      </If>
      <If when={platform.idiom === 'terminal'}>
        <View
          style={{
            flexDirection: 'row',
            alignItems: 'center',
            gap: 4,
            padding: compact() ? 0 : 4,
            backgroundColor: C.background,
            borderRadius: radius(8),
          }}
        >
          <Button
            selected={browser.filter() === 'all'}
            accessibilityLabel={tr('Show active conversations')}
            style={{ ...controlStyle(), flex: 1, alignItems: 'center', paddingHorizontal: 8 }}
            selectedStyle={{ backgroundColor: C.raised }}
            focusStyle={controlFocusStyle()}
            onPress={inputAction(chooseFilter, 'all')}
          >
            <Text style={{ color: browser.filter() === 'all' ? C.text : C.muted }}>
              {tr('Active')}
            </Text>
          </Button>
          <Button
            selected={browser.filter() === 'archived'}
            accessibilityLabel={tr('Show archived conversations')}
            style={{ ...controlStyle(), flex: 1, alignItems: 'center', paddingHorizontal: 8 }}
            selectedStyle={{ backgroundColor: C.raised }}
            focusStyle={controlFocusStyle()}
            onPress={inputAction(chooseFilter, 'archived')}
          >
            <Text style={{ color: browser.filter() === 'archived' ? C.text : C.muted }}>
              {tr('Archived')}
            </Text>
          </Button>
        </View>
      </If>
      <If when={platform.idiom !== 'terminal' && browser.filter() === 'archived'}>
        <Button
          accessibilityLabel={tr('Show active conversations')}
          onPress={inputAction(chooseFilter, 'all')}
          style={{
            ...controlStyle(),
            flexDirection: 'row',
            justifyContent: 'flex-start',
            alignItems: 'center',
            gap: 8,
            paddingHorizontal: 8,
            paddingVertical: 0,
            minHeight: navigationRowHeight(),
            height: navigationRowHeight(),
            borderRadius: radius(CONTROL_RADIUS),
          }}
          surface="subtle"
          focusStyle={quietFocusStyle()}
        >
          <Icon name="back" size={sidebarIconSize()} color={C.secondary} />
          <Text
            style={{ color: C.text, fontSize: fontSizes.secondary, fontWeight: fontWeights.medium }}
          >
            {tr('Archived')}
          </Text>
        </Button>
      </If>
      <If when={platform.idiom !== 'terminal'}>
        <View
          style={{ height: 1, backgroundColor: C.lineSoft, marginHorizontal: -sidebarPadding }}
        />
      </If>
      <If
        when={
          rowIds().length > 0 &&
          !props.connectionLost() &&
          !appUpdater.isInstalling() &&
          Boolean(
            browser.error() ||
              browser.projectError() ||
              (sortByGroup() && activeSessionGroupsError()),
          )
        }
      >
        <InlineCallout
          surface="chrome"
          tone="danger"
          message={String(
            browser.error() ||
              browser.projectError() ||
              (sortByGroup() ? activeSessionGroupsError() : ''),
          )}
          action={{ label: tr('Refresh'), onPress: inputAction(refresh, null) }}
        />
      </If>
      <DragGhostOverlay
        active={() => {
          const s = sessionDrop.state();
          if (!s) return null;
          const resolved = s.target ? resolveDropTarget(s.target.data) : null;
          return {
            label: s.label,
            point: s.point,
            icon: sessionDrop.icon(),
            targetLabel: resolved?.label ?? s.target?.label,
          };
        }}
      />
      <If
        when={
          platform.idiom !== 'terminal' &&
          !choosingWorkspace() &&
          browser.filter() === 'all' &&
          Boolean(sessionDrop.state()) &&
          !sessionDrop.state()!.item.session.pinned &&
          !hasPinned()
        }
      >
        <View
          ref={sessionDrop.registerTarget(
            'drop:pin-banner',
            { kind: 'pin' },
            { label: tr('Pinned'), priority: 10 },
          )}
          onLayout={() => sessionDrop.invalidate()}
          style={{
            height: 30,
            marginBottom: 6,
            paddingHorizontal: 10,
            borderRadius: radius(8),
            borderWidth: lineWidth(),
            borderStyle: isDropTargetHovered('drop:pin-banner') ? 'solid' : 'dashed',
            borderColor: isDropTargetHovered('drop:pin-banner') ? C.accent : C.line,
            backgroundColor: isDropTargetHovered('drop:pin-banner')
              ? stateLayer('selected')
              : C.card,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 6,
          }}
        >
          <Icon
            name="pin"
            size={13}
            color={isDropTargetHovered('drop:pin-banner') ? C.accentText : C.muted}
          />
          <Text
            style={{
              ...captionTextStyle,
              color: isDropTargetHovered('drop:pin-banner') ? C.accentText : C.secondary,
              fontWeight: fontWeights.medium,
            }}
          >
            {tr('Pinned')}
          </Text>
        </View>
      </If>
      <View
        style={{ flex: 1, minHeight: 0, gap: 8 }}
        onLayout={({ bounds }) => {
          listDockHeight.set(bounds.size.height);
          listDockWidth.set(bounds.size.width);
        }}
      >
        <List
          ref={(node) => {
            list = node;
            sessionDrop.registerClip('list')(node);
          }}
          contentOffset={
            (props.initialScrollY?.() ?? 0) > 0 ? { y: props.initialScrollY!() } : undefined
          }
          onScroll={({ offset }) => {
            props.onScrollYChange?.(offset.y);
            sessionDrop.invalidate();
          }}
          each={rowIds()}
          // The scrollbar floats over the list's trailing edge; reach into the
          // sidebar padding so it runs there, clear of the rows' times and buttons,
          // and 2pt in from the edge, clear of the docked sidebar's resize handle.
          contentStyle={
            platform.idiom === 'terminal'
              ? undefined
              : isRtlLayout()
                ? { paddingLeft: sidebarPadding }
                : { paddingRight: sidebarPadding }
          }
          scrollbarInset={
            platform.idiom === 'terminal' ? undefined : isRtlLayout() ? { left: 2 } : { right: 2 }
          }
          estimatedItemSize={rowHeight()}
          empty={() => (
            <View
              style={{
                height: viewportHeight(),
                alignItems: browser.loading() ? 'stretch' : 'center',
                justifyContent: browser.loading() ? 'flex-start' : 'center',
              }}
            >
              <If
                when={
                  !props.connectionLost() &&
                  !appUpdater.isInstalling() &&
                  Boolean(
                    browser.error() ||
                      browser.projectError() ||
                      (sortByGroup() && activeSessionGroupsError()),
                  )
                }
                else={
                  <If when={!browser.loading()} else={<SidebarListSkeleton />}>
                    <View style={{ alignItems: 'center', gap: 10 }}>
                      <Text style={{ color: C.muted }}>
                        {browser.filter() === 'archived'
                          ? tr('No archived conversations.')
                          : tr('No conversations yet.')}
                      </Text>
                      <If
                        when={browser.filter() !== 'archived' && Boolean(props.importConversation)}
                      >
                        <Button
                          testID="sidebar-empty-import-conversation"
                          surface="subtle"
                          accessibilityLabel={tr('Import conversation…')}
                          disabled={props.switching()}
                          onPress={() => {
                            const filter = props.fleet?.computerFilter();
                            props.importConversation?.(filter ? { rootId: filter } : undefined);
                          }}
                          style={{
                            ...controlStyle(),
                            height: 32,
                            paddingHorizontal: 12,
                            borderRadius: radius(8),
                            borderWidth: lineWidth(),
                            borderColor: C.lineSoft,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                          }}
                        >
                          <Icon name="download" size={14} color={C.secondary} />
                          <Text
                            style={{
                              fontSize: fontSizes.secondary,
                              color: C.secondary,
                              fontWeight: fontWeights.medium,
                            }}
                          >
                            {tr('Import conversation…')}
                          </Text>
                        </Button>
                      </If>
                    </View>
                  </If>
                }
              >
                <RegionEmptyError
                  compact
                  surface="chrome"
                  tone="danger"
                  title={String(
                    browser.error() ||
                      browser.projectError() ||
                      (sortByGroup() ? activeSessionGroupsError() : ''),
                  )}
                  retry={inputAction(refresh, null)}
                  retryLabel={tr('Refresh browser')}
                />
              </If>
            </View>
          )}
          onLayout={({ bounds: frame }) => viewportHeight.set(frame.size.height)}
          onLoadMore={loadMore}
          style={{
            flex: 1,
            minHeight: 32,
            marginEnd: platform.idiom === 'terminal' ? 0 : -sidebarPadding,
          }}
          accessibilityLabel={choosingWorkspace() ? tr('Workspace scopes') : tr('Conversations')}
        >
          {(id) => (
            <Each of={[id()]} key={(key: string) => key}>
              {(key) => {
                if (choosingWorkspace()) {
                  if (key() === 'action:add-project') {
                    return (
                      <View style={{ flexDirection: 'row', height: navigationRowHeight() }}>
                        <Button
                          accessibilityLabel={tr('Add project')}
                          disabled={
                            !props.addProject ||
                            addingProject() ||
                            Boolean(props.projectActionBusy?.()) ||
                            props.connectionLost()
                          }
                          onPress={
                            props.addProject ? inputAction(props.addProject, null) : undefined
                          }
                          style={{
                            flex: 1,
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            paddingHorizontal: 8,
                            borderRadius: 0,
                          }}
                          surface="subtle"
                          focusStyle={quietFocusStyle()}
                          disabledStyle={controlDisabledStyle}
                        >
                          <Icon name="plus" color={C.accent} />
                          <Text style={{ color: C.accent }}>
                            {addingProject() ? tr('Adding project…') : tr('Add project…')}
                          </Text>
                        </Button>
                      </View>
                    );
                  }
                  const initial = scopesById().get(key());
                  if (!initial) return <View />;
                  const scope = () => scopesById().get(key()) ?? initial;
                  const project = () =>
                    browser.projects().find((project) => project.reference.id === key());
                  return (
                    <View
                      style={{
                        flexDirection: 'row',
                        height: compact() ? 32 : 48,
                        paddingVertical: compact() ? 0 : 2,
                      }}
                    >
                      <Button
                        disabled={!scopesById().has(key())}
                        onPress={inputAction(chooseScope, scope().scope)}
                        style={{
                          flex: 1,
                          paddingHorizontal: 8,
                          justifyContent: 'center',
                          borderRadius: radius(CONTROL_RADIUS),
                        }}
                        surface="subtle"
                        focusStyle={quietFocusStyle()}
                      >
                        <Text style={[{ color: C.text }, { numberOfLines: 1 }]}>
                          {scope()?.title}
                        </Text>
                        <Text style={[{ color: C.muted }, { numberOfLines: 1 }]}>
                          {scope()?.detail}
                        </Text>
                      </Button>
                      <If when={project()}>
                        <Button
                          accessibilityLabel={tr('New conversation in {name}', {
                            name: project()?.name ?? '',
                          })}
                          disabled={props.switching() || !project()?.available || !project()?.path}
                          onPress={
                            project()?.path
                              ? inputAction(createWorkspace, {
                                  workspace: {
                                    kind: 'project',
                                    projectId: project()!.reference.id,
                                    path: project()!.path!,
                                  },
                                  origin: props.selected(),
                                  label: project()!.path ?? project()!.name,
                                })
                              : undefined
                          }
                        >
                          <Text style={{ color: C.accentText }}> + </Text>
                        </Button>
                      </If>
                    </View>
                  );
                }
                if (key() === 'section:projects') {
                  const unpinHovered = () => isDropTargetHovered('drop:projects');
                  return (
                    <View
                      ref={sessionDrop.registerTarget(
                        'drop:projects',
                        { kind: 'unpin' },
                        { label: tr('Unpin'), priority: 10, clip: 'list' },
                      )}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        height: navigationRowHeight(),
                        marginTop: key() === rowIds()[0] ? 0 : 8,
                        borderRadius: radius(CONTROL_RADIUS),
                        borderWidth: lineWidth(),
                        borderColor: unpinHovered() ? C.accent : 'transparent',
                        backgroundColor: unpinHovered() ? stateLayer('selected') : 'transparent',
                      }}
                    >
                      <View style={{ flex: 1, minWidth: 0, paddingStart: 8 }}>
                        <Text
                          role="header"
                          style={[sectionHeaderTextStyle(), { numberOfLines: 1 }]}
                        >
                          {tr('Projects')}
                        </Text>
                      </View>
                      <Button
                        accessibilityLabel={tr('Add project')}
                        tooltip={textTooltip(() =>
                          addingProject() ? tr('Adding project…') : tr('Add project'),
                        )}
                        disabled={
                          !props.addProject ||
                          addingProject() ||
                          Boolean(props.projectActionBusy?.()) ||
                          props.connectionLost()
                        }
                        onPress={props.addProject ? inputAction(props.addProject, null) : undefined}
                        style={{
                          width: navigationRowHeight(),
                          height: navigationRowHeight(),
                          alignItems: 'center',
                          justifyContent: 'center',
                          borderRadius: radius(CONTROL_RADIUS),
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('quiet') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                        focusStyle={quietFocusStyle()}
                        disabledStyle={controlDisabledStyle}
                      >
                        <If when={addingProject()} else={<Icon name="plus" color={C.muted} />}>
                          <LoadingIndicator size={12} label={tr('Adding project…')} />
                        </If>
                      </Button>
                    </View>
                  );
                }
                if (key() === 'empty:projects') {
                  return (
                    <View
                      style={{
                        height: navigationRowHeight(),
                        justifyContent: 'center',
                        paddingHorizontal: 8,
                      }}
                    >
                      <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                        {tr('No projects yet.')}
                      </Text>
                    </View>
                  );
                }
                if (key() === 'section:groups') {
                  const unpinHovered = () => isDropTargetHovered('drop:groups');
                  return (
                    <View
                      ref={sessionDrop.registerTarget(
                        'drop:groups',
                        { kind: 'unpin' },
                        { label: tr('Unpin'), priority: 10, clip: 'list' },
                      )}
                      style={{
                        flexDirection: 'row',
                        alignItems: 'center',
                        height: navigationRowHeight(),
                        marginTop: key() === rowIds()[0] ? 0 : 8,
                        borderRadius: radius(CONTROL_RADIUS),
                        borderWidth: lineWidth(),
                        borderColor: unpinHovered() ? C.accent : 'transparent',
                        backgroundColor: unpinHovered() ? stateLayer('selected') : 'transparent',
                      }}
                    >
                      <View style={{ flex: 1, minWidth: 0, paddingStart: 8 }}>
                        <Text
                          role="header"
                          style={[sectionHeaderTextStyle(), { numberOfLines: 1 }]}
                        >
                          {tr('Groups')}
                        </Text>
                      </View>
                      <Button
                        accessibilityLabel={tr('New group')}
                        tooltip={textTooltip(() => tr('New group'))}
                        disabled={!canCreateGroup() || groupBusy()}
                        onPress={() =>
                          groupDialog.set({ kind: 'create', targetRootId: createTargetRootId() })
                        }
                        style={{
                          width: navigationRowHeight(),
                          height: navigationRowHeight(),
                          alignItems: 'center',
                          justifyContent: 'center',
                          borderRadius: radius(CONTROL_RADIUS),
                        }}
                        hoverStyle={{ backgroundColor: stateLayer('quiet') }}
                        activeStyle={{ backgroundColor: stateLayer('press') }}
                        focusStyle={quietFocusStyle()}
                        disabledStyle={controlDisabledStyle}
                      >
                        <Icon name="plus" color={C.muted} />
                      </Button>
                    </View>
                  );
                }
                if (key() === 'empty:groups') {
                  return (
                    <View
                      style={{
                        height: navigationRowHeight(),
                        justifyContent: 'center',
                        paddingHorizontal: 8,
                      }}
                    >
                      <Text style={[{ ...captionTextStyle, color: C.muted }, { numberOfLines: 1 }]}>
                        {tr('No groups yet.')}
                      </Text>
                    </View>
                  );
                }
                if (key().startsWith('show-more:')) {
                  const groupKey = key().slice('show-more:'.length);
                  const open = () => expanded().has(groupKey);
                  const hiddenCount = () => {
                    const group = groupsById().get(groupKey);
                    if (!group) return 0;
                    const all = group.sessions;
                    return Math.max(
                      0,
                      all.length -
                        withinLimit(group, all, projectSessionLimit(group), unreadIds()).length,
                    );
                  };
                  const isCustomGroupFooter = Boolean(groupsById().get(groupKey)?.logicalGroup);
                  return (
                    <View
                      ref={sessionDrop.registerTarget(
                        `drop:show-more:${groupKey}`,
                        isCustomGroupFooter
                          ? { kind: 'group', groupKey }
                          : { kind: 'folder', groupKey },
                        { priority: 15, clip: 'list' },
                      )}
                      onLayout={() => sessionDrop.invalidate()}
                      style={{ flexDirection: 'row', height: navigationRowHeight() }}
                    >
                      <Button
                        accessibilityLabel={tr(
                          open()
                            ? 'Show fewer conversations in {name}'
                            : 'Show more conversations in {name}',
                          { name: groupsById().get(groupKey)?.name ?? '' },
                        )}
                        onPress={inputAction(toggleProjectSessions, groupKey)}
                        style={{
                          flex: 1,
                          flexDirection: 'row',
                          alignItems: 'center',
                          gap: 6,
                          paddingStart:
                            showProjectsSection() || groupKey.startsWith('custom:')
                              ? 8 + projectIndent
                              : 8,
                          paddingEnd: 8,
                          borderRadius: radius(CONTROL_RADIUS),
                        }}
                        surface="subtle"
                        focusStyle={quietFocusStyle()}
                      >
                        <Text style={{ ...captionTextStyle, color: C.muted }}>
                          {open()
                            ? tr('Show fewer project conversations')
                            : tr('Show {count} more conversations', { count: hiddenCount() })}
                        </Text>
                        <Icon name={open() ? 'up' : 'down'} size={14} color={C.muted} />
                      </Button>
                    </View>
                  );
                }
                const groupKey = key().startsWith('group:') ? key().slice('group:'.length) : '';
                const initialGroup = groupsById().get(groupKey);
                if (initialGroup) {
                  const group = () => groupsById().get(groupKey) ?? initialGroup;
                  if (initialGroup.key.startsWith('time:')) {
                    const unpinHovered = () => isDropTargetHovered(`drop:${group().key}`);
                    return (
                      <View
                        ref={sessionDrop.registerTarget(
                          `drop:${group().key}`,
                          { kind: 'unpin' },
                          { label: tr('Unpin'), priority: 10, clip: 'list' },
                        )}
                        style={{
                          height: navigationRowHeight(),
                          justifyContent: 'center',
                          paddingHorizontal: 8,
                          marginTop: key() === rowIds()[0] ? 0 : 8,
                          borderRadius: radius(CONTROL_RADIUS),
                          borderWidth: lineWidth(),
                          borderColor: unpinHovered() ? C.accent : 'transparent',
                          backgroundColor: unpinHovered() ? stateLayer('selected') : 'transparent',
                        }}
                      >
                        <Text
                          role="header"
                          style={[sectionHeaderTextStyle(), { numberOfLines: 1 }]}
                        >
                          {group().name}
                        </Text>
                      </View>
                    );
                  }
                  if (initialGroup.key === 'ungrouped') {
                    const ungroupedDropHovered = () => hoveredUngrouped();
                    const open = () => !collapsed().has(group().key);
                    const groupHasUnread = () => group().sessions.some((id) => unreadIds().has(id));
                    return (
                      <View
                        ref={sessionDrop.registerTarget(
                          'drop:ungrouped',
                          { kind: 'ungroup' },
                          { label: tr('Ungrouped'), priority: 20, clip: 'list' },
                        )}
                        onLayout={() => sessionDrop.invalidate()}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          height: navigationRowHeight(),
                          marginTop: key() === rowIds()[0] ? 0 : 8,
                          borderRadius: radius(CONTROL_RADIUS),
                          borderWidth: lineWidth(),
                          borderColor: ungroupedDropHovered() ? C.accent : 'transparent',
                          backgroundColor: ungroupedDropHovered()
                            ? stateLayer('selected')
                            : 'transparent',
                        }}
                      >
                        <Button
                          accessibilityLabel={tr(open() ? 'Collapse {name}' : 'Expand {name}', {
                            name: group().name,
                          })}
                          onPress={inputAction(toggleGroup, group().key)}
                          style={{
                            flex: 1,
                            minWidth: 0,
                            height: navigationRowHeight(),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 6,
                            paddingHorizontal: 8,
                            borderRadius: radius(CONTROL_RADIUS),
                          }}
                          surface="subtle"
                          focusStyle={quietFocusStyle()}
                        >
                          <Text
                            role="header"
                            style={[
                              sectionHeaderTextStyle(),
                              { flex: 1, minWidth: 0 },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {group().name}
                          </Text>
                          <If when={!open() && groupHasUnread()}>
                            <Icon name="unread" color={C.accentText} />
                          </If>
                          <Icon name={open() ? 'up' : 'down'} size={14} color={C.muted} />
                        </Button>
                      </View>
                    );
                  }
                  if (initialGroup.customGroup) {
                    const customGroupKey = initialGroup.key;
                    const open = () => !collapsed().has(group().key);
                    const afterGroupsSection = () =>
                      rowIds()[rowIds().indexOf(key()) - 1] === 'section:groups';
                    const logicalUnreadTargets = () => {
                      const logical = group().logicalGroup;
                      const localCandidates = [
                        ...unreadSummary().sessions,
                        ...sessionsById().values(),
                      ];
                      if (!logical) {
                        return {
                          localSessions: hasLocalSurface()
                            ? projectUnreadSessions(group(), localCandidates)
                            : [],
                          remoteTargets: remoteUnreadInGroup(group()),
                        };
                      }
                      const fleet = props.fleet;
                      if (!fleet) {
                        return collectLogicalGroupUnreadTargets({
                          logicalGroup: logical,
                          localRootId: '',
                          localCandidates,
                          remoteCandidates: [],
                          isRootConnected: () => false,
                        });
                      }
                      const activeRootId = fleet.activeRootId();
                      const webActiveRows =
                        fleet.localRootId === null && activeRootId
                          ? localCandidates.map((session) => ({
                              ref: {
                                rootId: activeRootId,
                                sessionId: session.id,
                                kind: 'agent' as const,
                              },
                              session,
                            }))
                          : [];
                      return collectLogicalGroupUnreadTargets({
                        logicalGroup: logical,
                        localRootId: fleet.localRootId,
                        localCandidates,
                        remoteCandidates: [
                          ...fleet.catalog.unreadSessions(),
                          ...fleet.catalog.merged().rows,
                          ...fleet.catalog.groupedRows(),
                          ...webActiveRows,
                        ],
                        isRootConnected: isFleetRootConnected,
                      });
                    };
                    const groupUnread = () => logicalUnreadTargets().localSessions;
                    const groupRemoteUnread = (): FleetMarkReadTarget[] =>
                      logicalUnreadTargets().remoteTargets;
                    const groupHasUnread = () => group().sessions.some((id) => unreadIds().has(id));
                    const canMarkRead = () =>
                      (Boolean(props.markSessionsRead) && groupUnread().length > 0) ||
                      (Boolean(props.fleet?.markReadTargets) && groupRemoteUnread().length > 0);
                    const customDropHovered = () => hoveredCustomGroupKey() === customGroupKey;
                    const currentLogicalGroup = (): LogicalSessionGroup | null =>
                      group().logicalGroup ?? null;
                    const hasOnlineBacking = () => {
                      const logical = currentLogicalGroup();
                      if (!logical) return false;
                      return logical.backing.some((entry) => isGroupTargetRootOnline(entry.rootId));
                    };
                    const row = (
                      <View
                        ref={sessionDrop.registerTarget(
                          `drop:custom:${customGroupKey}`,
                          { kind: 'group', groupKey: customGroupKey },
                          { label: initialGroup.name, priority: 20, clip: 'list' },
                        )}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          height: navigationRowHeight(),
                          marginTop: key() === rowIds()[0] || afterGroupsSection() ? 0 : 8,
                          borderRadius: radius(CONTROL_RADIUS),
                          borderWidth: lineWidth(),
                          borderColor: customDropHovered() ? C.accent : 'transparent',
                          backgroundColor: customDropHovered()
                            ? stateLayer('selected')
                            : 'transparent',
                        }}
                      >
                        <Button
                          accessibilityLabel={tr(open() ? 'Collapse {name}' : 'Expand {name}', {
                            name: group().name,
                          })}
                          onPress={inputAction(toggleGroup, group().key)}
                          style={{
                            flex: 1,
                            minWidth: 0,
                            height: navigationRowHeight(),
                            flexDirection: 'row',
                            alignItems: 'center',
                            gap: 8,
                            paddingHorizontal: 8,
                            borderRadius: radius(CONTROL_RADIUS),
                          }}
                          surface="subtle"
                          focusStyle={quietFocusStyle()}
                        >
                          <Icon name={open() ? 'down' : 'right'} size={12} color={C.muted} />
                          <Icon
                            name={open() ? 'folderOpen' : 'folder'}
                            size={sidebarIconSize()}
                            color={C.secondary}
                          />
                          <Text
                            style={[
                              {
                                fontSize: fontSizes.secondary,
                                lineHeight: 18,
                                fontWeight: fontWeights.medium,
                                color: C.text,
                                flex: 1,
                                minWidth: 0,
                              },
                              { numberOfLines: 1 },
                            ]}
                          >
                            {group().name}
                          </Text>
                          <If when={!open() && groupHasUnread()}>
                            <Icon name="unread" color={C.accentText} />
                          </If>
                        </Button>
                      </View>
                    );
                    return (
                      <ContextMenu
                        disabled={
                          props.switching() ||
                          groupBusy() ||
                          (!hasOnlineBacking() && !canMarkRead())
                        }
                        offset={4}
                        margin={8}
                        popupStyle={floatingStyle()}
                        trigger={row}
                      >
                        <SessionGroupMenuItems
                          name={group().name}
                          canMarkRead={canMarkRead()}
                          markReadDisabled={
                            isMarkingRead() || (groupUnread().length > 0 && props.connectionLost())
                          }
                          renameDisabled={!hasOnlineBacking()}
                          deleteDisabled={!hasOnlineBacking()}
                          onMarkRead={() => {
                            const localTargets = groupUnread();
                            const remoteTargets = groupRemoteUnread();
                            if (localTargets.length > 0) props.markSessionsRead?.(localTargets);
                            if (remoteTargets.length > 0) {
                              void props.fleet?.markReadTargets?.(remoteTargets);
                            }
                          }}
                          onRename={() => {
                            const target = currentLogicalGroup();
                            if (target) groupDialog.set({ kind: 'rename', group: target });
                          }}
                          onDelete={() => {
                            const target = currentLogicalGroup();
                            if (!target) return;
                            groupDialog.set({ kind: 'delete', group: target });
                          }}
                        />
                      </ContextMenu>
                    );
                  }
                  const open = () => !collapsed().has(group().key);
                  const pinned = initialGroup.pinned;
                  const workspace = () =>
                    pinned || group().remoteOnly ? null : groupWorkspace(group());
                  const connectedCheckouts = () => {
                    const fleet = props.fleet;
                    if (!fleet || pinned) return [];
                    return group().checkouts.filter((checkout) =>
                      fleet
                        .roots()
                        .some(
                          (root) =>
                            root.rootId === checkout.rootId &&
                            root.connected &&
                            root.endpoints.includes('agent'),
                        ),
                    );
                  };
                  const afterProjectsSection = () =>
                    !pinned && rowIds()[rowIds().indexOf(key()) - 1] === 'section:projects';
                  const projectRow = () => !pinned && showProjectsSection();
                  const hasHeaderComputer = () => projectRow() && group().headerComputer !== null;
                  const groupHeight = () =>
                    platform.idiom === 'terminal'
                      ? hasHeaderComputer()
                        ? 48
                        : 32
                      : hasHeaderComputer()
                        ? sidebarRowHeight() > 36
                          ? 46
                          : 42
                        : navigationRowHeight();
                  const canCreate = () =>
                    browser.filter() === 'all' &&
                    (workspace() !== null || connectedCheckouts().length > 0);
                  const canRename = () =>
                    projectRow() &&
                    !group().remoteOnly &&
                    Boolean(props.renameProject) &&
                    group().project !== null &&
                    !group().project!.archived;
                  const removeTarget = (): SidebarProjectRemoveTarget | null => {
                    const current = group();
                    if (current.remoteOnly) return null;
                    if (current.project !== null) {
                      return {
                        kind: 'project',
                        key: current.key,
                        name: current.name,
                        project: current.project,
                        knownSessionCount: current.sessions.length,
                        maybeMore: browser.hasMore(),
                      };
                    }
                    const seed = current.sessions.find((id) => !isRemoteRowKey(id));
                    if (current.key.startsWith('path:') && current.path !== null && seed) {
                      return {
                        kind: 'path',
                        key: current.key,
                        name: current.name,
                        path: current.path,
                        seedSessionId: seed,
                        knownSessionCount: current.sessions.length,
                        maybeMore: browser.hasMore(),
                      };
                    }
                    return null;
                  };
                  const canRemove = () =>
                    projectRow() && Boolean(props.removeProject) && removeTarget() !== null;
                  const groupUnread = () =>
                    hasLocalSurface()
                      ? projectUnreadSessions(group(), [
                          ...unreadSummary().sessions,
                          ...sessionsById().values(),
                        ])
                      : [];
                  const groupRemoteUnread = () => {
                    const fleet = props.fleet;
                    if (!fleet) return [];
                    return collectRemoteProjectUnreadTargets({
                      group: group(),
                      localRootId: fleet.localRootId,
                      roots: fleet.roots(),
                      remoteRows: fleet.catalog.merged().rows,
                      botStates: fleet.catalog.botStates(),
                    });
                  };
                  const groupHasUnread = () => group().sessions.some((id) => unreadIds().has(id));
                  const canMarkRead = () =>
                    projectRow() &&
                    browser.filter() === 'all' &&
                    ((Boolean(props.markSessionsRead) && groupUnread().length > 0) ||
                      (Boolean(props.fleet?.markReadTargets) && groupRemoteUnread().length > 0));
                  const hasMenu = () =>
                    projectRow() &&
                    (canCreate() ||
                      Boolean(props.importConversation) ||
                      canMarkRead() ||
                      canRename() ||
                      canRemove());
                  const dropId = `drop:group:${initialGroup.key}`;
                  const groupDropHovered = () =>
                    pinned
                      ? isDropTargetHovered(dropId) || activeResolvedDropTarget()?.kind === 'pin'
                      : hoveredFolderKey() === group().key;
                  const row = (
                    <View
                      ref={sessionDrop.registerTarget(
                        dropId,
                        pinned ? { kind: 'pin' } : { kind: 'folder', groupKey: initialGroup.key },
                        {
                          label: pinned ? tr('Pinned') : initialGroup.name,
                          priority: pinned ? 10 : 20,
                          clip: 'list',
                        },
                      )}
                      onLayout={() => sessionDrop.invalidate()}
                      style={{
                        flexDirection: 'row',
                        alignItems: hasHeaderComputer() ? 'flex-start' : 'center',
                        height: groupHeight(),
                        // Each workspace after the first starts its own block.
                        marginTop: key() === rowIds()[0] || afterProjectsSection() ? 0 : 8,
                        borderRadius: radius(CONTROL_RADIUS),
                        borderWidth: lineWidth(),
                        borderColor: groupDropHovered() ? C.accent : 'transparent',
                        backgroundColor: groupDropHovered()
                          ? stateLayer('selected')
                          : 'transparent',
                      }}
                    >
                      <Button
                        accessibilityLabel={tr(open() ? 'Collapse {name}' : 'Expand {name}', {
                          name: group().name,
                        })}
                        onPress={inputAction(toggleGroup, group().key)}
                        style={{
                          flex: 1,
                          minWidth: 0,
                          height: groupHeight(),
                          flexDirection: hasHeaderComputer() ? 'column' : 'row',
                          alignItems: hasHeaderComputer() ? 'stretch' : 'center',
                          justifyContent: 'center',
                          gap: hasHeaderComputer() ? 1 : pinned ? 6 : 8,
                          paddingHorizontal: 8,
                          borderRadius: radius(CONTROL_RADIUS),
                        }}
                        surface="subtle"
                        focusStyle={quietFocusStyle()}
                      >
                        <If
                          when={hasHeaderComputer()}
                          else={
                            <>
                              <Icon name={open() ? 'down' : 'right'} size={12} color={C.muted} />
                              <If when={projectRow()}>
                                <Icon
                                  name={open() ? 'folderOpen' : 'folder'}
                                  size={sidebarIconSize()}
                                  color={C.secondary}
                                />
                              </If>
                              <Text
                                role={pinned ? 'header' : undefined}
                                style={[
                                  projectRow()
                                    ? {
                                        fontSize: fontSizes.secondary,
                                        lineHeight: 18,
                                        fontWeight: fontWeights.medium,
                                        color: C.text,
                                        flex: 1,
                                        minWidth: 0,
                                      }
                                    : {
                                        ...sectionHeaderTextStyle(),
                                        ...(pinned ? { flexShrink: 1 } : { flex: 1, minWidth: 0 }),
                                      },
                                  { numberOfLines: 1 },
                                ]}
                              >
                                {group().name}
                              </Text>
                              <If when={!open() && groupHasUnread()}>
                                <Icon name="unread" color={C.accentText} />
                              </If>
                            </>
                          }
                        >
                          <View
                            style={{
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 6,
                            }}
                          >
                            <Icon name={open() ? 'down' : 'right'} size={12} color={C.muted} />
                            <Icon
                              name={open() ? 'folderOpen' : 'folder'}
                              size={sidebarIconSize()}
                              color={C.secondary}
                            />
                            <Text
                              style={[
                                {
                                  fontSize: fontSizes.secondary,
                                  lineHeight: 18,
                                  fontWeight: fontWeights.medium,
                                  color: C.text,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {group().name}
                            </Text>
                            <If when={!open() && groupHasUnread()}>
                              <Icon name="unread" color={C.accentText} />
                            </If>
                          </View>
                          <View
                            style={{
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: 4,
                              paddingStart: 38,
                            }}
                          >
                            <Icon
                              name={
                                group().headerComputer!.rootKind === 'wsl' ? 'terminal' : 'globe'
                              }
                              size={11}
                              color={group().headerComputer!.offline ? C.warning : C.muted}
                            />
                            <Text
                              style={[
                                {
                                  ...menuDetailTextStyle,
                                  color: group().headerComputer!.offline ? C.warning : C.muted,
                                  flex: 1,
                                  minWidth: 0,
                                },
                                { numberOfLines: 1, textOverflow: 'ellipsis' },
                              ]}
                            >
                              {group().headerComputer!.name}
                            </Text>
                          </View>
                        </If>
                      </Button>
                      <If when={canCreate()}>
                        <If
                          when={connectedCheckouts().length > 1 && props.fleet !== undefined}
                          else={
                            <Button
                              accessibilityLabel={tr('New conversation in {name}', {
                                name: group().name,
                              })}
                              tooltip={textTooltip(() =>
                                tr('New conversation in {name}', { name: group().name }),
                              )}
                              disabled={props.switching()}
                              onPress={() => {
                                const localWs = workspace();
                                if (localWs) {
                                  inputAction(createWorkspace, {
                                    workspace: localWs,
                                    origin: props.selected(),
                                    label: group().project?.path ?? group().name,
                                  })();
                                  return;
                                }
                                const remoteCheckout = connectedCheckouts()[0];
                                if (remoteCheckout) {
                                  props.fleet?.newConversationOn(
                                    remoteCheckout.rootId,
                                    remoteCheckout,
                                  );
                                }
                              }}
                              style={{
                                width: navigationRowHeight(),
                                height: navigationRowHeight(),
                                alignItems: 'center',
                                justifyContent: 'center',
                                borderRadius: radius(CONTROL_RADIUS),
                              }}
                              surface="subtle"
                              focusStyle={quietFocusStyle()}
                              disabledStyle={controlDisabledStyle}
                            >
                              <Icon name="squarePen" size={sidebarIconSize()} color={C.muted} />
                            </Button>
                          }
                        >
                          <Menu
                            offset={4}
                            margin={8}
                            align="end"
                            popupStyle={floatingStyle()}
                            trigger={
                              <Button
                                accessibilityLabel={tr('New conversation in {name}', {
                                  name: group().name,
                                })}
                                tooltip={textTooltip(() =>
                                  tr('New conversation in {name}', { name: group().name }),
                                )}
                                disabled={props.switching()}
                                style={{
                                  width: navigationRowHeight(),
                                  height: navigationRowHeight(),
                                  alignItems: 'center',
                                  justifyContent: 'center',
                                  borderRadius: radius(CONTROL_RADIUS),
                                }}
                                surface="subtle"
                                focusStyle={quietFocusStyle()}
                                disabledStyle={controlDisabledStyle}
                              >
                                <Icon name="squarePen" size={sidebarIconSize()} color={C.muted} />
                              </Button>
                            }
                          >
                            <Each
                              of={connectedCheckouts()}
                              key={(item) => `${item.rootId}:${item.path}`}
                            >
                              {(checkout) => {
                                const root = () =>
                                  props.fleet?.roots().find((r) => r.rootId === checkout().rootId);
                                const label = () => {
                                  const base =
                                    root()?.kind === 'local'
                                      ? tr('This computer')
                                      : (root()?.name ?? checkout().rootId);
                                  const sameRootCount = connectedCheckouts().filter(
                                    (c) => c.rootId === checkout().rootId,
                                  ).length;
                                  if (sameRootCount <= 1) return base;
                                  const segments = checkout().path.split(/[\\/]/).filter(Boolean);
                                  const tail = segments.slice(-2).join('/') || checkout().path;
                                  return `${base} · ${tail}`;
                                };
                                return (
                                  <MenuItem
                                    onSelect={() => {
                                      if (
                                        checkout().rootId === props.fleet?.localRootId &&
                                        workspace()
                                      ) {
                                        inputAction(createWorkspace, {
                                          workspace: workspace()!,
                                          origin: props.selected(),
                                          label: group().project?.path ?? group().name,
                                        })();
                                      } else {
                                        props.fleet?.newConversationOn(
                                          checkout().rootId,
                                          checkout(),
                                        );
                                      }
                                    }}
                                    style={menuRowStyle()}
                                    hoverStyle={menuRowHoverStyle()}
                                  >
                                    <Icon
                                      name={
                                        root()?.kind === 'wsl'
                                          ? 'terminal'
                                          : root()?.kind === 'remote'
                                            ? 'globe'
                                            : 'app'
                                      }
                                      size={14}
                                      color={C.secondary}
                                    />
                                    <Text style={{ fontSize: fontSizes.body, color: C.text }}>
                                      {label()}
                                    </Text>
                                  </MenuItem>
                                );
                              }}
                            </Each>
                          </Menu>
                        </If>
                      </If>
                    </View>
                  );
                  if (pinned) return row;
                  return (
                    <ContextMenu
                      disabled={
                        !hasMenu() ||
                        props.switching() ||
                        (!group().remoteOnly && props.connectionLost()) ||
                        Boolean(props.projectActionBusy?.())
                      }
                      offset={4}
                      margin={8}
                      popupStyle={floatingStyle()}
                      trigger={row}
                    >
                      <ProjectMenuItems
                        name={group().name}
                        canCreate={canCreate()}
                        canMarkRead={canMarkRead()}
                        markReadDisabled={
                          isMarkingRead() || (groupUnread().length > 0 && props.connectionLost())
                        }
                        canRename={canRename()}
                        canRemove={canRemove()}
                        removeConfirms={
                          group().sessions.length > 0 ||
                          browser.hasMore() ||
                          group().project === null
                        }
                        onCreate={() => {
                          const target = workspace();
                          if (target) {
                            createWorkspace({
                              workspace: target,
                              origin: props.selected(),
                              label: group().project?.path ?? group().name,
                            });
                            return;
                          }
                          const remoteCheckout = connectedCheckouts()[0];
                          if (remoteCheckout) {
                            props.fleet?.newConversationOn(remoteCheckout.rootId, remoteCheckout);
                          }
                        }}
                        onImport={
                          props.importConversation
                            ? () => {
                                const targetWorkspace = workspace();
                                const projectPath =
                                  group().project?.path ??
                                  connectedCheckouts()[0]?.path ??
                                  (targetWorkspace?.kind === 'directory'
                                    ? targetWorkspace.path
                                    : undefined);
                                const rootId = group().remoteOnly
                                  ? connectedCheckouts()[0]?.rootId
                                  : undefined;
                                props.importConversation?.({
                                  cwd: projectPath,
                                  workspacePath: projectPath,
                                  rootId,
                                });
                              }
                            : undefined
                        }
                        onMarkRead={() => {
                          const localTargets = groupUnread();
                          const remoteTargets = groupRemoteUnread();
                          if (localTargets.length > 0) props.markSessionsRead?.(localTargets);
                          if (remoteTargets.length > 0) {
                            void props.fleet?.markReadTargets?.(remoteTargets);
                          }
                        }}
                        onRename={() => {
                          const project = group().project;
                          if (project && !project.archived) props.renameProject?.(project);
                        }}
                        onRemove={() => {
                          const target = removeTarget();
                          if (target) props.removeProject?.(target);
                        }}
                      />
                    </ContextMenu>
                  );
                }
                const entry = () => entriesByKey().get(key());
                const localSession = () => sessionsById().get(key());
                const session = () => entry()?.session ?? localSession();
                const isRemote = () => Boolean(entry() && !entry()!.isLocal);
                const isMirrored = () => Boolean(entry()?.mirrored);
                const canActRemote = () =>
                  isRemote() && !isMirrored() && isFleetRootConnected(entry()!.ref.rootId);
                const showActions = (target: {
                  session: SessionActionTarget;
                  origin: string | null;
                  action: SessionMenuAction;
                }) => {
                  if (target.session.id === key()) openActions(target);
                };
                // On the desktop the More button sits inside the row and shows on
                // the selected row, while the pointer is on the row, while keyboard
                // focus is inside the row, or while its menu is open.
                const hovered = signal(false);
                const focusedWithin = signal(false);
                const menuOpen = signal(false);
                const menuItems = () => {
                  if (isRemote()) {
                    const remoteEntry = entry()!;
                    const canGroupRemote =
                      platform.idiom !== 'terminal' &&
                      canActRemote() &&
                      remoteEntry.session.kind === 'agent' &&
                      !remoteEntry.session.archived &&
                      !nestedRows().has(key());
                    const remoteCurrentGroupId =
                      remoteEntry.session.groupId ??
                      (props.fleet?.localRootId === null &&
                      remoteEntry.ref.rootId === props.fleet.activeRootId()
                        ? (sessionsById().get(remoteEntry.session.id)?.groupId ?? null)
                        : null);
                    return (
                      <SessionMenuItems
                        session={sessionActionTarget(remoteEntry.session)}
                        select={(action) => openRemoteSessionAction(remoteEntry, action)}
                        onMarkRead={
                          props.fleet?.markReadTargets &&
                          canActRemote() &&
                          remoteEntry.session.hasUnread &&
                          !remoteEntry.session.archived &&
                          remoteEntry.session.tailMessageId
                            ? () =>
                                void props.fleet?.markReadTargets?.([
                                  {
                                    kind: 'session',
                                    rootId: remoteEntry.ref.rootId,
                                    sessionId: remoteEntry.ref.sessionId,
                                  },
                                ])
                            : undefined
                        }
                        markReadDisabled={isMarkingRead()}
                        onMoveToGroup={
                          canGroupRemote
                            ? () =>
                                groupDialog.set({
                                  kind: 'move',
                                  targetRootId: remoteEntry.ref.rootId,
                                  sessionId: remoteEntry.ref.sessionId,
                                  currentGroupId: remoteCurrentGroupId,
                                })
                            : undefined
                        }
                        onRemoveFromGroup={
                          canGroupRemote && Boolean(remoteCurrentGroupId)
                            ? () => runEntryGroupAssignment(remoteEntry, null, null, false)
                            : undefined
                        }
                        groupActionDisabled={groupBusy()}
                      />
                    );
                  }
                  const current = localSession()!;
                  const target = {
                    session: sessionActionTarget(current),
                    origin: props.selected(),
                  };
                  return (
                    <SessionMenuItems
                      session={target.session}
                      childrenAvailable
                      besideAvailable={Boolean(
                        props.canOpenBeside?.() &&
                          target.session.id !== props.selected() &&
                          !props.beside?.().includes(target.session.id),
                      )}
                      onMarkRead={
                        props.markSessionsRead &&
                        current.hasUnread &&
                        !current.archived &&
                        current.tailMessageId
                          ? () => props.markSessionsRead?.([current])
                          : undefined
                      }
                      markReadDisabled={props.connectionLost() || isMarkingRead()}
                      onMoveToGroup={
                        platform.idiom !== 'terminal' &&
                        !current.archived &&
                        !nestedRows().has(key())
                          ? () =>
                              groupDialog.set({
                                kind: 'move',
                                targetRootId:
                                  entry()?.ref.rootId ?? props.fleet?.localRootId ?? null,
                                sessionId: current.id,
                                currentGroupId: current.groupId ?? null,
                              })
                          : undefined
                      }
                      onRemoveFromGroup={
                        platform.idiom !== 'terminal' &&
                        !current.archived &&
                        !nestedRows().has(key()) &&
                        Boolean(current.groupId)
                          ? () => {
                              const currentEntry = entry();
                              if (currentEntry)
                                runEntryGroupAssignment(currentEntry, null, null, false);
                            }
                          : undefined
                      }
                      groupActionDisabled={props.connectionLost() || groupBusy()}
                      select={(action) => showActions({ ...target, action })}
                    />
                  );
                };
                // Title of the conversation that created this one, including when the
                // immediate parent is an unpinned intermediate session outside the current page.
                const creatorTitle = () => {
                  const current = localSession();
                  if (!current?.parentSessionId || nestedRows().has(key())) return '';
                  const listed = sessionsById().get(current.parentSessionId);
                  if (listed) return listed.title || tr('Untitled conversation');
                  if (current.parentTitle !== undefined) {
                    return current.parentTitle || tr('Untitled conversation');
                  }
                  return '';
                };
                // The Bot is not in this list, so its workers cannot nest under it; mark them
                // with the Bot's own icon (a text caption would shorten the title).
                const botWorker = () => {
                  const parent = localSession()?.parentSessionId;
                  return parent != null && parent === props.botSession?.();
                };
                const activityKnown = () =>
                  isRemote() ? !isMirrored() : !props.connectionLost() && !browser.error();
                const isBubble = () => platform.idiom !== 'terminal' && nestedRows().has(key());
                const bubbleWaiting = () =>
                  isBubble() && activityKnown() && session()?.activity === 'waiting';
                const nested = () => platform.idiom !== 'terminal' && nestedRows().has(key());
                const enclosingGroup = () => sessionGroupById().get(key());
                const inProject = () =>
                  (showProjectsSection() && !pinnedRows().has(key())) ||
                  Boolean(enclosingGroup()?.customGroup);
                const inProjectsGroup = () => showProjectsSection() && !pinnedRows().has(key());
                const subtitleTokens = () => {
                  const current = session();
                  if (!current || isBubble() || platform.idiom === 'terminal') return [];
                  const parentLabel = current.pinned ? creatorTitle() : '';
                  const pinnedFrom = parentLabel ? tr('From {title}', { title: parentLabel }) : '';
                  return buildSessionSubtitle({
                    root: entry()?.root ?? null,
                    hasMultipleComputers: hasMultipleComputers(),
                    hasLocalRoot: hasLocalRoot(),
                    inProject: inProjectsGroup(),
                    projectHeaderShowsComputer: Boolean(
                      inProjectsGroup() && enclosingGroup()?.headerComputer,
                    ),
                    waitingLabel:
                      activityKnown() && current.activity === 'waiting'
                        ? sessionStatusCaption.waiting
                        : undefined,
                    projectLabel: entry()?.projectLabel || localWorkspaceLabel(current.workspace),
                    branchLabel: branchCaption(current) || undefined,
                    pinnedFromLabel: pinnedFrom || undefined,
                    mirrored: isMirrored(),
                  });
                };
                const isTwoLine = () =>
                  platform.idiom !== 'terminal' && !isBubble() && subtitleTokens().length > 0;
                const itemHeight = () => (isTwoLine() ? (compact() ? 46 : 52) : rowHeight());
                const canOpenMenu = () => (isRemote() ? canActRemote() : Boolean(session()));
                const actionsShown = () =>
                  canOpenMenu() &&
                  (platform.idiom === 'terminal' ||
                    hovered() ||
                    focusedWithin() ||
                    menuOpen() ||
                    highlightedId() === key() ||
                    actions()?.session.id === key() ||
                    (isRemote() &&
                      remoteActions()?.ref.rootId === entry()?.ref.rootId &&
                      remoteActions()?.session.id === entry()?.ref.sessionId));
                const current = () => highlightedId() === key();
                const updatedAt = () => session()?.updatedAt;
                const lane = () =>
                  activityKnown() && session()?.activity === 'waiting'
                    ? 'waiting'
                    : activityKnown() &&
                        (session()?.activity === 'working' || session()?.hasActiveChildren)
                      ? 'working'
                      : session()?.hasUnread
                        ? 'unread'
                        : !isBubble() && isValidRelativeTimestamp(updatedAt())
                          ? 'time'
                          : null;
                const nestedOffset = () => (inProject() ? projectIndent : 0);
                const row = (
                  <View
                    ref={
                      isRemote() && !canActRemote()
                        ? undefined
                        : sessionDrop.registerTarget(
                            `drop:row:${key()}`,
                            { kind: 'row', sessionId: key() },
                            { priority: 15, clip: 'list' },
                          )
                    }
                    style={{
                      flexDirection: 'row',
                      height: itemHeight(),
                      paddingVertical: compact() ? 0 : 2,
                      // Under the conversation that created it.
                      paddingStart: nested() ? nestInset + nestedOffset() : 0,
                    }}
                  >
                    <If when={nested()}>
                      <GuideLine
                        last={() => lastNestedRows().has(key())}
                        height={itemHeight}
                        offset={nestedOffset}
                      />
                    </If>
                    <View
                      onMouseEnter={() => hovered.set(true)}
                      onMouseLeave={() => hovered.set(false)}
                      onFocusIn={() => focusedWithin.set(true)}
                      onFocusOut={() => focusedWithin.set(false)}
                      style={{
                        flex: 1,
                        minWidth: 0,
                        flexDirection: 'row',
                        borderRadius: radius(CONTROL_RADIUS),
                        ...(platform.idiom === 'terminal'
                          ? {}
                          : current()
                            ? sidebarSelectedRowStyle()
                            : {
                                backgroundColor: props.beside?.().includes(key())
                                  ? stateLayer('selected')
                                  : hovered()
                                    ? stateLayer('quiet')
                                    : 'transparent',
                              }),
                      }}
                    >
                      <View
                        {...sessionDrop.draggableProps(
                          () => entry()!,
                          () => ({
                            label: session()?.title || tr('Untitled conversation'),
                            icon: 'conversation',
                            disabled:
                              !entry() ||
                              !canDragEntry(entry()!) ||
                              isBubble() ||
                              browser.filter() !== 'all',
                          }),
                        )}
                        style={{ flex: 1, minWidth: 0, flexDirection: 'row' }}
                      >
                        <Button
                          accessibilityLabel={(() => {
                            const base =
                              isRemote() && entry()?.root
                                ? tr('{title} on {computer}', {
                                    title: session()?.title || tr('Untitled conversation'),
                                    computer: entry()!.root!.name,
                                  })
                                : tr('Open conversation {title}', {
                                    title: session()?.title || tr('Untitled conversation'),
                                  });
                            const activeLane = lane();
                            if (activeLane === 'waiting')
                              return `${base} · ${sessionStatusCaption.waiting}`;
                            if (activeLane === 'working')
                              return `${base} · ${sessionStatusCaption.working}`;
                            return base;
                          })()}
                          disabled={!session()}
                          selected={highlightedId() === key()}
                          accessibilityState={{
                            current: highlightedId() === key() ? 'page' : undefined,
                          }}
                          tooltip={
                            platform.idiom === 'terminal'
                              ? undefined
                              : textTooltip(() => {
                                  if (isMirrored()) return tr('Offline mirror · Read only');
                                  const parentLabel = creatorTitle();
                                  return parentLabel
                                    ? tr('From {title}', { title: parentLabel })
                                    : botWorker()
                                      ? tr('From {title}', { title: tr('Baka') })
                                      : undefined;
                                })
                          }
                          onPress={() => {
                            if (isRemote()) {
                              selectSequence += 1;
                              invalidateRemoteActionIntent();
                              props.fleet?.openSession(entry()!.ref);
                              return;
                            }
                            inputAction(select, { id: key(), origin: props.selected() })();
                          }}
                          style={{
                            flex: 1,
                            minWidth: 0,
                            paddingStart: inProject() && !nested() ? 8 + projectIndent : 8,
                            paddingEnd:
                              platform.idiom === 'terminal' || isBubble()
                                ? 8
                                : Math.max(48, Math.ceil(40 * fontScale()) + 8),
                            paddingVertical: isTwoLine() ? 4 : 0,
                            justifyContent: 'center',
                            gap: isTwoLine() ? 2 : 0,
                            borderRadius: radius(CONTROL_RADIUS),
                            opacity: sessionDrop.state()?.item.key === key() ? 0.35 : 1,
                            backgroundColor:
                              platform.idiom === 'terminal'
                                ? highlightedId() === key()
                                  ? C.line
                                  : C.surface
                                : 'transparent',
                          }}
                          hoverStyle={
                            platform.idiom === 'terminal'
                              ? { backgroundColor: C.line }
                              : current() && sidebarSelectedUsesSheet()
                                ? { backgroundColor: layered(C.sheet, 'hover') }
                                : undefined
                          }
                          activeStyle={{
                            backgroundColor:
                              current() && sidebarSelectedUsesSheet()
                                ? layered(C.sheet, 'press')
                                : stateLayer('press'),
                          }}
                          focusStyle={quietFocusStyle()}
                        >
                          <View
                            style={[
                              { flexDirection: 'row', alignItems: 'center', gap: 6 },
                              { pointerEvents: 'none' },
                            ]}
                          >
                            <Text
                              style={[
                                platform.idiom === 'terminal'
                                  ? {
                                      color:
                                        current() || session()?.hasUnread ? C.accentText : C.text,
                                      flex: 1,
                                    }
                                  : {
                                      color: C.text,
                                      fontWeight: current() ? fontWeights.medium : undefined,
                                      flex: 1,
                                      minWidth: 0,
                                    },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {session()?.title || tr('Untitled conversation')}
                            </Text>
                            <If when={bubbleWaiting()}>
                              <Text
                                style={[
                                  {
                                    ...captionTextStyle,
                                    color: C.accentText,
                                    fontWeight: fontWeights.medium,
                                    flexShrink: 0,
                                  },
                                  { numberOfLines: 1 },
                                ]}
                              >
                                {sessionStatusCaption.waiting}
                              </Text>
                            </If>
                            <If when={platform.idiom !== 'terminal' && botWorker()}>
                              <Icon name="baka" color={C.muted} />
                            </If>
                            <If when={platform.idiom === 'terminal' && session()?.hasUnread}>
                              <Icon name="unread" color={C.accentText} />
                            </If>
                          </View>
                          <If when={isTwoLine()}>
                            <View
                              style={[
                                {
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 4,
                                  minWidth: 0,
                                },
                                { pointerEvents: 'none' },
                              ]}
                            >
                              <Each
                                of={subtitleTokens().map((token, idx) => ({ token, idx }))}
                                key={(item) => `${item.idx}:${item.token.kind}`}
                              >
                                {(item) => {
                                  const tok = () => item().token;
                                  const computerTok = () => {
                                    const t = tok();
                                    return t.kind === 'computer' ? t : null;
                                  };
                                  const labelText = () => {
                                    const t = tok();
                                    return t.kind === 'computer' ? t.name : t.text;
                                  };
                                  return (
                                    <View
                                      style={{
                                        flexDirection: 'row',
                                        alignItems: 'center',
                                        gap: 4,
                                        flexShrink: tok().kind === 'text' ? 1 : 0,
                                        minWidth: 0,
                                      }}
                                    >
                                      <If when={item().idx > 0}>
                                        <Text
                                          style={{
                                            ...menuDetailTextStyle,
                                            color: C.muted,
                                            flexShrink: 0,
                                          }}
                                        >
                                          ·
                                        </Text>
                                      </If>
                                      <If when={computerTok() !== null}>
                                        <Icon
                                          name={
                                            computerTok()!.rootKind === 'wsl' ? 'terminal' : 'globe'
                                          }
                                          size={11}
                                          color={computerTok()!.offline ? C.warning : C.muted}
                                        />
                                      </If>
                                      <Text
                                        style={[
                                          {
                                            ...menuDetailTextStyle,
                                            color:
                                              tok().kind === 'waiting'
                                                ? C.accentText
                                                : computerTok()?.offline
                                                  ? C.warning
                                                  : C.muted,
                                            fontWeight:
                                              tok().kind === 'waiting'
                                                ? fontWeights.medium
                                                : undefined,
                                            flexShrink: tok().kind === 'text' ? 1 : 0,
                                            minWidth: 0,
                                          },
                                          { numberOfLines: 1 },
                                        ]}
                                      >
                                        {labelText()}
                                      </Text>
                                    </View>
                                  );
                                }}
                              </Each>
                            </View>
                          </If>
                          <If when={platform.idiom === 'terminal'}>
                            <Text
                              style={[
                                { color: C.muted, ...menuDetailTextStyle },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {props.connectionLost() || browser.error()
                                ? ''
                                : session()?.activity === 'waiting'
                                  ? `${sessionStatusCaption.waiting} · `
                                  : session()?.activity === 'working' ||
                                      session()?.hasActiveChildren
                                    ? `${sessionStatusCaption.working} · `
                                    : ''}
                              {session() && branchCaption(session()!)
                                ? `${branchCaption(session()!)} · `
                                : ''}
                              {session()?.workspace.path
                                ? pathBasename(session()!.workspace.path)
                                : undefined}
                            </Text>
                          </If>
                        </Button>
                      </View>
                      <If
                        when={platform.idiom !== 'terminal' && lane() !== null && !actionsShown()}
                      >
                        <If
                          when={lane() === 'time'}
                          else={
                            <View
                              style={[
                                {
                                  position: 'absolute',
                                  end: 8,
                                  top: 0,
                                  ...(isTwoLine() ? { height: 28 } : { bottom: 0 }),
                                  width: 16,
                                  alignItems: 'center',
                                  justifyContent: 'center',
                                },
                                { pointerEvents: 'none' },
                              ]}
                            >
                              <If
                                when={lane() === 'working' || lane() === 'waiting'}
                                else={
                                  <View
                                    style={{
                                      width: 6,
                                      height: 6,
                                      borderRadius: 3,
                                      backgroundColor: C.accent,
                                    }}
                                  />
                                }
                              >
                                <AgentLoader
                                  state={() => (lane() === 'waiting' ? 'waiting' : 'working')}
                                  size={14}
                                  surface={() => C.chrome}
                                  nudgeY={0}
                                />
                              </If>
                            </View>
                          }
                        >
                          <View
                            accessibilityElementsHidden
                            style={[
                              {
                                position: 'absolute',
                                right: 8,
                                top: 0,
                                ...(isTwoLine() ? { height: 28 } : { bottom: 0 }),
                                justifyContent: 'center',
                              },
                              { pointerEvents: 'none' },
                            ]}
                          >
                            <Text
                              style={[
                                {
                                  ...menuDetailTextStyle,
                                  color: C.muted,
                                  textAlign: 'right',
                                  fontVariant: ['tabular-nums'],
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {formatSidebarRelativeTime(updatedAt(), relativeTimeNow(), tr('now'))}
                            </Text>
                          </View>
                        </If>
                      </If>
                      <If when={canOpenMenu()}>
                        <Menu
                          offset={4}
                          margin={8}
                          align="end"
                          popupStyle={floatingStyle()}
                          onOpenChange={({ open }) => menuOpen.set(open)}
                          trigger={
                            <Button
                              accessibilityLabel={tr('Actions for {title}', {
                                title: session()?.title || tr('Untitled conversation'),
                              })}
                              disabled={!session()}
                              style={[
                                {
                                  ...(platform.idiom === 'terminal'
                                    ? {
                                        width: 32,
                                        alignSelf: isTwoLine() ? 'flex-start' : 'stretch',
                                        height: isTwoLine() ? 28 : undefined,
                                      }
                                    : {
                                        position: 'absolute',
                                        end: 0,
                                        top: 0,
                                        width: 32,
                                        ...(isTwoLine() ? { height: 28 } : { bottom: 0 }),
                                      }),
                                  alignItems: 'center',
                                  justifyContent: 'center',
                                  borderRadius: radius(8),
                                  opacity: actionsShown() ? 1 : 0,
                                },
                                { pointerEvents: actionsShown() ? 'auto' : 'none' },
                              ]}
                              surface="subtle"
                              // Closing the menu returns focus here, and a click elsewhere
                              // keeps it, so the desktop shows focus as the icon alone.
                              focusStyle={
                                platform.idiom === 'terminal' ? controlFocusStyle() : { opacity: 1 }
                              }
                            >
                              <Icon name="more" color={C.muted} />
                            </Button>
                          }
                        >
                          {menuItems()}
                        </Menu>
                      </If>
                    </View>
                  </View>
                );
                return (
                  <View>
                    <If
                      when={
                        platform.idiom === 'terminal' &&
                        hasPinned() &&
                        (key() === visibleSessions()[0]?.id || key() === firstUnpinned())
                      }
                    >
                      <Text
                        style={{
                          ...captionTextStyle,
                          color: C.muted,
                          paddingHorizontal: 8,
                          paddingVertical: 4,
                        }}
                      >
                        {session()?.pinned ? tr('Pinned') : tr('Conversations')}
                      </Text>
                    </If>
                    <ContextMenu
                      disabled={!canOpenMenu()}
                      offset={4}
                      margin={8}
                      popupStyle={floatingStyle()}
                      onOpenChange={({ open }) => menuOpen.set(open)}
                      trigger={row}
                    >
                      {menuItems()}
                    </ContextMenu>
                  </View>
                );
              }}
            </Each>
          )}
        </List>
        <If when={showLoadingMore()}>
          <LoadingIndicator />
        </If>
        <WhatsNewSidebarCard
          eligible={() => props.docked() && !props.pinSidebar && (props.visible?.() ?? true)}
          availableHeight={listDockHeight}
          availableWidth={listDockWidth}
        />
      </View>

      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          ...(platform.idiom === 'terminal'
            ? { paddingTop: 8, borderTopWidth: 1, borderTopColor: C.line }
            : {}),
        }}
      >
        <Button
          accessibilityLabel={tr('Open settings')}
          // The application menu owns ⌘, only where the app draws its own title bar.
          tooltip={textTooltip(() =>
            ownTitleBar ? `${tr('Settings')} · ${keymap.label('mod+,')}` : undefined,
          )}
          onPress={inputAction(props.settings, props.selected())}
          // Starts where New conversation's icon and label do, like the rows above it.
          style={{
            ...controlStyle(),
            flex: 1,
            minHeight: navigationRowHeight(),
            height: navigationRowHeight(),
            paddingVertical: 0,
            flexDirection: 'row',
            justifyContent: 'flex-start',
            alignItems: 'center',
            gap: 8,
            paddingHorizontal: 8,
            borderRadius: radius(CONTROL_RADIUS),
          }}
          surface="subtle"
          focusStyle={
            platform.idiom === 'terminal' ? { backgroundColor: C.pressed } : quietFocusStyle()
          }
        >
          <Icon name="settings" size={sidebarIconSize()} color={C.secondary} />
          <Text style={{ color: C.secondary, fontSize: fontSizes.secondary }}>
            {tr('Settings')}
          </Text>
        </Button>
        <If when={platform.idiom !== 'terminal'}>
          <Button
            selected={browser.filter() === 'archived'}
            accessibilityLabel={tr(
              browser.filter() === 'archived'
                ? 'Show active conversations'
                : 'Show archived conversations',
            )}
            tooltip={textTooltip(() => tr('Archived'))}
            onPress={inputAction(
              chooseFilter,
              browser.filter() === 'archived' ? 'all' : 'archived',
            )}
            style={{
              ...controlStyle(),
              minHeight: navigationRowHeight(),
              width: navigationRowHeight(),
              height: navigationRowHeight(),
              paddingVertical: 0,
              paddingHorizontal: 0,
              borderRadius: radius(CONTROL_RADIUS),
              alignItems: 'center',
              justifyContent: 'center',
            }}
            selectedStyle={{ backgroundColor: stateLayer('selected') }}
            surface="subtle"
            focusStyle={quietFocusStyle()}
          >
            <Icon
              name="archive"
              size={sidebarIconSize()}
              color={browser.filter() === 'archived' ? C.accentText : C.muted}
              filled={browser.filter() === 'archived'}
            />
          </Button>
        </If>
        <SidebarUpdateButton />
      </View>

      <Each of={actions() ? [actions()!] : []} key={(target) => target}>
        {(item) => {
          const target = item();
          return (
            <SessionActions
              session={target.session}
              action={target.action}
              current={() => alive && actions() === target && props.selected() === target.origin}
              close={closeActions}
              notice={(msg) =>
                toast.show({
                  id: 'workbench.session-action-error',
                  tone: 'danger',
                  message: renderText(msg),
                })
              }
              change={(action) => props.changeSession(action, target.origin)}
              openSession={(id) => {
                void select({ id, origin: target.origin });
              }}
              openBeside={
                props.canOpenBeside?.() &&
                target.session.id !== props.selected() &&
                !props.beside?.().includes(target.session.id)
                  ? () => props.openBeside?.(target.session.id)
                  : undefined
              }
            />
          );
        }}
      </Each>
      <Each of={remoteActions() ? [remoteActions()!] : []} key={(target) => target}>
        {(item) => {
          const target = item();
          return (
            <HostProvider value={target.host}>
              <SessionActions
                session={target.session}
                action={target.action}
                current={() => alive && remoteActions() === target}
                close={() => {
                  invalidateRemoteActionIntent();
                  if (remoteActions() === target) remoteActions.set(null);
                }}
                notice={(msg) =>
                  toast.show({
                    id: 'workbench.remote-session-action-error',
                    tone: 'danger',
                    message: renderText(msg),
                  })
                }
                change={(action) => runRemoteSessionAction(target, action)}
                openSession={(sessionId) => {
                  props.fleet?.openSession({
                    rootId: target.ref.rootId,
                    sessionId,
                    kind: target.ref.kind,
                  });
                }}
              />
            </HostProvider>
          );
        }}
      </Each>
      <Each of={groupDialog() ? [groupDialog()!] : []} key={(dialog) => dialog}>
        {(item) => {
          const dialog = item();
          const closeDialog = () => groupDialog.set(null);
          if (dialog.kind === 'create') {
            const targetId = dialog.targetRootId;
            return (
              <SessionGroupCreateDialog
                existingGroups={() => {
                  const hostGroups = groupsByRootMap().get(targetId ?? '') ?? [];
                  if (props.fleet && props.fleet.computerFilter() === null) {
                    return [
                      ...hostGroups,
                      ...availableLogicalGroups().map((g) => ({ id: g.key, name: g.name })),
                    ];
                  }
                  return hostGroups;
                }}
                onCreate={async (trimmedName) => {
                  const targetHost = await hostForRoot(targetId);
                  return createSessionGroup(targetHost, trimmedName);
                }}
                blocked={() => !isGroupTargetRootOnline(targetId) || groupBusy()}
                close={closeDialog}
              />
            );
          }
          if (dialog.kind === 'rename') {
            const logical = dialog.group;
            return (
              <SessionGroupRenameDialog
                group={{ id: logical.primary.groupId, name: logical.name }}
                onRename={
                  props.fleet
                    ? async (trimmedName) => {
                        const summary = await renameLogicalSessionGroup({
                          group: logical,
                          rawName: trimmedName,
                          roots: props.fleet!.roots(),
                          groupsByRoot: groupsByRootMap(),
                          hostForRoot: (id): Promise<GroupControlHost> => hostForRoot(id),
                        });
                        for (const id of summary.updatedRootIds)
                          groupCreationCache.invalidateRoot(id);
                        reportMultiHostGroupSummary('rename', summary);
                      }
                    : undefined
                }
                existingGroups={props.fleet ? undefined : () => groupsByRootMap().get('') ?? []}
                blocked={() => groupBusy()}
                close={closeDialog}
              />
            );
          }
          if (dialog.kind === 'delete') {
            const logical = dialog.group;
            return (
              <SessionGroupDeleteDialog
                group={{ id: logical.primary.groupId, name: logical.name }}
                onDelete={
                  props.fleet
                    ? async () => {
                        const summary = await deleteLogicalSessionGroup({
                          group: logical,
                          roots: props.fleet!.roots(),
                          hostForRoot: (id): Promise<GroupControlHost> => hostForRoot(id),
                        });
                        for (const id of summary.updatedRootIds)
                          groupCreationCache.invalidateRoot(id);
                        reportMultiHostGroupSummary('delete', summary);
                      }
                    : undefined
                }
                blocked={() => groupBusy()}
                close={closeDialog}
              />
            );
          }
          const targetId = dialog.targetRootId ?? '';
          const moveLogicalGroups = () => availableLogicalGroups();
          const currentLogicalKey = () => {
            if (dialog.currentGroupId === null) return null;
            const match = moveLogicalGroups().find((g) =>
              g.backing.some((b) => b.rootId === targetId && b.groupId === dialog.currentGroupId),
            );
            return match?.key ?? dialog.currentGroupId;
          };
          return (
            <SessionMoveToGroupDialog
              sessionId={dialog.sessionId}
              currentGroupId={currentLogicalKey()}
              groups={() => moveLogicalGroups().map((g) => ({ id: g.key, name: g.name }))}
              existingTargetHostGroups={() => groupsByRootMap().get(targetId) ?? []}
              onAssign={async (selectedKey) => {
                const targetLogical =
                  selectedKey === null
                    ? null
                    : (moveLogicalGroups().find((g) => g.key === selectedKey) ?? null);
                await assignSessionToLogicalGroup({
                  targetRootId: targetId,
                  sessionId: dialog.sessionId,
                  targetGroup: targetLogical,
                  existingRootGroups: groupsByRootMap().get(targetId) ?? [],
                  hostForRoot: (id): Promise<GroupControlHost> => hostForRoot(id),
                  creationCache: groupCreationCache,
                });
              }}
              onCreateAndAssign={async (trimmedName) => {
                const targetHost = await hostForRoot(targetId);
                const created = await createSessionGroup(targetHost, trimmedName);
                await assignSessionToLogicalGroup({
                  targetRootId: targetId,
                  sessionId: dialog.sessionId,
                  targetGroup: {
                    name: created.name,
                    backing: [{ rootId: targetId, groupId: created.id, name: created.name }],
                  },
                  existingRootGroups: groupsByRootMap().get(targetId) ?? [],
                  hostForRoot: () => targetHost,
                });
              }}
              groupsError={() => activeSessionGroupsError()}
              blocked={() => !isGroupTargetRootOnline(dialog.targetRootId) || groupBusy()}
              close={closeDialog}
            />
          );
        }}
      </Each>
    </View>
  );
}
