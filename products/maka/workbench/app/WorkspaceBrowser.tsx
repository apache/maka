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

import { shouldShowCurrentWorkspaceScope } from '../../../../plugins/agent/conversations/ui/bakaWorkspaceUi';
import { delayed } from './delayed';
import { LOADING_DELAY_MS, LoadingIndicator, SidebarListSkeleton } from './Loading';
import {
  Button,
  FONT_SIZES,
  FONT_WEIGHTS,
  MenuItem,
  Tooltip,
  animateDisclosure,
  dropdownMotionConfig,
  resolveControlFocusStyle,
  resolveControlStyle,
  resolveDisabledStyle,
  resolveFloatingSurfaceStyle,
  resolveFocusRingStyle,
  resolveInteractiveSurfaceTextColors,
  resolveMenuDetailTextStyle,
  resolveMenuRowStyle,
  resolveSecondaryTextStyle,
  resolveSectionHeaderStyle,
  resolveSidebarLabelStyle,
  resolveSidebarSelectedRowInteractiveColors,
  resolveSidebarSelectedRowStyle,
  resolveThemeNominalRadius,
  useResolvedTheme,
  useUiOverlays,
  type ResolvedTheme,
} from '@maka-agent/ui';
import { InlineCallout, RegionEmptyError } from './Feedback';
import { appUpdater } from './appUpdater';
import { errorText, message, renderText } from './text';
import { toast } from './toastStore';
import { tr, isRtlLayout } from './locale';
import { formatCount } from './numberFormat';
import {
  batch,
  cleanup,
  computed,
  effect,
  inputAction,
  signal,
  Text,
  untracked,
  View,
  Image,
  List,
  platform,
  reduceMotion,
} from 'nsh';
import type { ListRef, Signal, ViewRef } from 'nsh';
import { Select } from 'nsh/base';
import logo from './assets/maka.png';
import { keymap } from 'nsh';
import { windowSize } from 'nsh';

const isTouchIdiom = () => platform.idiom === 'phone' || platform.idiom === 'pad';
const compact = () => windowSize().height < 480;
const singleLineText = { numberOfLines: 1, textOverflow: 'ellipsis' } as const;
const bodyTextStyle = () => ({
  fontSize: FONT_SIZES.body,
  lineHeight: useResolvedTheme().terminal ? 16 : 24,
});
type SidebarPalette = {
  readonly canvas: ReturnType<typeof resolveInteractiveSurfaceTextColors>;
  readonly floating: ReturnType<typeof resolveInteractiveSurfaceTextColors>;
  readonly selected: ReturnType<typeof resolveSidebarSelectedRowInteractiveColors>;
  readonly sectionHeader: ReturnType<typeof resolveSectionHeaderStyle>;
};
const sidebarPaletteCache = new WeakMap<ResolvedTheme, SidebarPalette>();
const resolveSidebarPalette = (theme: ResolvedTheme): SidebarPalette => {
  const cached = sidebarPaletteCache.get(theme);
  if (cached) return cached;
  const palette: SidebarPalette = {
    canvas: resolveInteractiveSurfaceTextColors(theme, 'canvas', { includeSelected: true }),
    floating: resolveInteractiveSurfaceTextColors(theme, 'floating'),
    selected: resolveSidebarSelectedRowInteractiveColors(theme),
    sectionHeader: resolveSectionHeaderStyle(theme, 'canvas'),
  };
  sidebarPaletteCache.set(theme, palette);
  return palette;
};
const canvasText = () => resolveSidebarPalette(useResolvedTheme()).canvas;
const floatingText = () => resolveSidebarPalette(useResolvedTheme()).floating;
const sidebarSelectedColors = () => resolveSidebarPalette(useResolvedTheme()).selected;
import { duplicateProjectNameCounts, projectParentFolder } from './sidebarHierarchyCore';
import { createDropSession, DragGhostOverlay } from './dragDrop';
import {
  bakaAvatarStatusKey,
  deriveBakaAvatarState,
  workbenchAvatar,
  type BakaSessionSnapshot,
} from './bakaAvatarState';
import { defaultBakaAppearance } from './bakaAppearance';
import { BakaSidebarAvatar } from './BakaSidebarAvatar';
import { allocateSidebarSectionHeights, canHandOff } from './bakaWorkbenchCore';
import { createSidebarWorkSection } from './BakaTaskBoard';
import { SidebarSectionChevron } from './SidebarFoldRow';
import {
  SIDEBAR_MARK_GAP,
  SIDEBAR_MARK_SLOT,
  SidebarStatusMark,
  type SidebarStatusKind,
} from './SidebarStatusMark';
import { handoffLabel } from './BakaTaskHeader';
import type { ObservedState } from './bakaTranscriptCore';
import { Icon } from './Icon';
import type { Browsing, BrowserProject, BrowserScope, BrowserWorkspace } from './browsing';
import { createHost, HostProvider, useHost, type Host } from './host';
import type { UiHost } from '../../../../packages/plugin-sdk/src/workbench.js';
import { ComputerFilterPopover, type WorkspaceBrowserFleet } from './ComputerFilterPopover';
import { scopeRoot } from './rootClient';
import {
  buildLogicalSessionGroups,
  buildSessionSubtitle,
  collectLogicalGroupUnreadTargets,
  countBakaOpenChoices,
  collectMultiComputerUnreadTargets,
  collectRemoteProjectUnreadTargets,
  hasAnyBakaUnread,
  isAnyBakaSelected,
  isRemoteRowKey,
  mergeMultiComputerSidebar,
  projectComputerPlacement,
  remoteRowKey,
  resolveNewConversationRoute,
  type FleetMarkReadTarget,
  type UnifiedSessionEntry,
  type UnifiedSidebarGroup,
} from './sidebarMultiComputer';
import type { ScopedSessionRef } from './scopedRoots';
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
  desktopSidebarGroups,
  groupWorkspace,
  mergeGroupedSessions,
  mergeUnreadSessions,
  projectUnreadSessions,
  holdOrder,
  type ConversationGroup,
} from './conversationGroups';
import { collectUnread, type UnreadSummary } from './notifications';
import { sidebarPreferences, type SidebarSortMode } from './sidebarPreferences';
import { formatSidebarRelativeTime } from './sidebarRelativeTime';
import { workspaceSessions } from './sessionNesting';
import type {
  AgentSession,
  ComposerDropBounds,
} from '../../../../packages/plugin-sdk/src/index.js';
import {
  hasForkPrefix,
  performSessionAction,
  showArchiveUndo,
  sessionActionTarget,
  unwrapControlReceipt,
  type SessionAction,
  type SessionActionTarget,
} from './sessionLifecycle';
import { sessionStatusCaption } from './sessionStatus';
import { CONTROL_RADIUS } from './sideCardLayout';
import {
  ownTitleBar,
  PANEL_INSET,
  sidebarIconSize,
  sidebarRowHeight,
  windowTitleBarHeight,
  windowDrag,
} from './chrome';
import { SidebarUpdateButton } from './SidebarUpdateButton';
import { WhatsNewSidebarCard } from './WhatsNew';
import {
  ContextMenu,
  Menu,
  holdSidebarHover,
  sidebarTopInset,
  sidebarTitleButtonStyle,
  sidebarActionGap,
} from './Workbench';

/** A conversation on screen that takes a reference to another one. */
export type ChatDropTarget = {
  readonly sessionId: string;
  measure(): Promise<ComposerDropBounds | null>;
  insert(
    session: Pick<AgentSession, 'id' | 'title' | 'kind'> & {
      rootId: string;
      rootName?: string;
    },
  ): void;
};

export type WorkspaceBrowserProps = {
  chats?: (() => readonly ChatDropTarget[]) | undefined;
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
  /** Warms a hovered or pressed local session ahead of selection. */
  prefetchSession?(id: string): void;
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
  /** Open the persistent Baka; absent when the Baka mode is not offered. */
  openBaka?(expectedSessionId: string | null): void;
  /** Whether the Automations workspace is currently shown in the main pane. */
  automationsActive?(): boolean;
  /** Open the Automations workspace in the main pane. */
  openAutomations?(): void;
  /** The Baka Session, listed only through its own entry. */
  bakaSession?(): string | null | undefined;
  /** Current session snapshot for the local Baka itself (activity / unread / terminal state). */
  bakaSelfSession?(): BakaSessionSnapshot | null;
  /** Live active direct child sessions of the local Baka (without sticky retained rows). */
  bakaActiveWorkers?(): readonly AgentSession[];
  /** Recent observed worker ending/progress receipts for the local Baka. */
  bakaWorkerReceipts?(): ReadonlyMap<string, ObservedState>;
  /** Count of open Baka action items (choices + waiting workers) for the local root. */
  bakaOpenChoicesCount?(): number;
  /** Waiting (and currently viewed sticky) children eligible to bubble under their parent. */
  bubbledChildren?(): readonly AgentSession[];
  /** Pin a selected bubble row in place until the user navigates away. */
  onSelectBubble?(bubble: AgentSession | null): void;
  /** Top-level root of the currently open child conversation, highlighted without inserting a row. */
  selectedRoot?(): string | null;
  settings(expectedSessionId: string | null): void;
  search(expectedSessionId: string | null): void;
  changeSession(action: SessionAction, expectedSessionId: string | null): Promise<void>;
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
  /** Whether the full app-wide unread snapshot (catalog + Baka head) is ready for bulk clear. */
  unreadReady?(): boolean;
  /** Marks specific conversations as read without switching to them. */
  markSessionsRead?(sessions: readonly AgentSession[]): void;
  /** Marks every unread conversation (including Baka outbox) as read. */
  markAllRead?(): void;
  /** Whether a bulk mark-read action is currently in flight. */
  markingRead?(): boolean;
  collapsedGroups?: Signal<ReadonlySet<string>>;
};

type WorkspaceGroup = ConversationGroup<BrowserProject> & { name: string };

// A row under another starts where that one's title does.
const nestInset = SIDEBAR_MARK_SLOT + SIDEBAR_MARK_GAP;
const sidebarSectionGap = 24;
const sidebarGroupGap = 16;
const bakaRowHeight = 36;
/** Conversations untouched for this long step back. */
const QUIET_AFTER_MS = 14 * 24 * 60 * 60 * 1000;
const sidebarPadding = platform.idiom === 'terminal' ? 12 : PANEL_INSET;
function groupDropStyle(hovered: boolean) {
  if (!hovered) return {};
  const t = useResolvedTheme();
  return {
    boxShadow: `inset 0 0 0 ${t.geometry.lineWidth}px ${t.colors.accent}`,
    backgroundColor: t.surfaces.canvas.states.selected,
  };
}

function sidebarActionStyle() {
  const size = isTouchIdiom() ? sidebarRowHeight() : 26;
  return {
    width: size,
    minHeight: size,
    height: size,
    paddingHorizontal: 0,
    paddingVertical: 0,
    flexShrink: 0,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
  } as const;
}

function ConversationSortSelect() {
  const theme = () => useResolvedTheme();
  const modes = computed(() => [
    { value: 'project' as const, title: tr('Group conversations by project') },
    { value: 'group' as const, title: tr('Group conversations by group') },
    { value: 'time' as const, title: tr('Group conversations by time') },
  ]);
  return (
    <Select
      accessibilityLabel={tr('Conversation grouping')}
      value={sidebarPreferences.sortMode()}
      items={modes()}
      style={{ flexShrink: 0 }}
      align="end"
      offset={4}
      {...dropdownMotionConfig(theme(), 'bottom', 'end')}
      popupStyle={{ ...resolveFloatingSurfaceStyle(theme()), minWidth: 148, padding: 4 }}
      trigger={
        <View
          tooltip={<Tooltip content={tr('Conversation grouping')} />}
          style={sidebarActionStyle()}
          hoverStyle={{ backgroundColor: theme().surfaces.canvas.states.hover }}
          activeStyle={{ backgroundColor: theme().surfaces.canvas.states.press }}
          focusVisibleStyle={resolveFocusRingStyle(theme())}
        >
          <Icon name="filter" size={14} color={canvasText().muted} />
        </View>
      }
      itemClass={`rounded-lg focus:bg-[${theme().surfaces.floating.states.hover}]`}
      renderItem={(mode) => (
        <View style={resolveMenuRowStyle(theme())}>
          <Text
            style={{
              ...resolveSecondaryTextStyle(theme()),
              color: floatingText().text,
              flex: 1,
            }}
          >
            {mode.title}
          </Text>
          <If when={mode.value === sidebarPreferences.sortMode()}>
            <Icon name="check" size={14} color={floatingText().accent} />
          </If>
        </View>
      )}
      onChange={({ value }) => {
        const mode = modes().find((mode) => mode.value === value);
        if (mode) sidebarPreferences.setSortMode(mode.value);
      }}
    />
  );
}

function GroupFolder(props: { open: boolean }) {
  return (
    <View style={{ width: SIDEBAR_MARK_SLOT, alignItems: 'center', flexShrink: 0 }}>
      <Icon
        name={props.open ? 'folderOpen' : 'folder'}
        size={sidebarIconSize()}
        color={canvasText().muted}
      />
    </View>
  );
}

/** What a branch is, for its row. Forks renamed or titled before the prefix still read as forks. */
function branchCaption(session: { title: string; branch?: AgentSession['branch'] }): string {
  if (session.branch?.side) return tr('Side question');
  return session.branch && !hasForkPrefix(session.title) ? tr('Fork') : '';
}

export function WorkspaceBrowser(props: WorkspaceBrowserProps) {
  const overlays = useUiOverlays();
  const work = platform.idiom === 'terminal' ? undefined : props.fleet?.bakaWorkbench;
  const browser = props.browsing;
  const hovered = signal(false);
  const conversationsCollapsed = () =>
    platform.idiom !== 'terminal' &&
    browser.filter() === 'all' &&
    sidebarPreferences.conversationsCollapsed();
  const sidebarPalette = computed(() => resolveSidebarPalette(useResolvedTheme()));
  const canvasText = () => sidebarPalette().canvas;
  const floatingText = () => sidebarPalette().floating;
  const sidebarSelectedColors = () => sidebarPalette().selected;
  const sidebarSectionHeaderStyle = () => sidebarPalette().sectionHeader;
  const roomActive = () => props.fleet?.roomActive?.() ?? false;
  const navText = () => (useResolvedTheme().terminal ? canvasText().text : canvasText().secondary);
  const automationsSelected = () =>
    Boolean(props.fleet?.automationsActive?.() || props.automationsActive?.());
  const bakaSelected = () => {
    if (roomActive()) return false;
    if (work) return work.active() && work.isBakaSelected();
    const fleet = props.fleet;
    return isAnyBakaSelected({
      automationsActive: automationsSelected(),
      localRootId: fleet?.localRootId ?? null,
      localBakaSessionId: props.bakaSession?.() ?? null,
      localSelectedId: props.selected(),
      selectedRef: fleet?.selectedRef() ?? null,
      bakaStates: fleet?.catalog.bakaStates() ?? new Map(),
    });
  };
  // Desktop rows hold one line; the terminal's also name the workspace.
  const rowHeight = () =>
    platform.idiom === 'terminal' ? (compact() ? 32 : 48) : sidebarRowHeight();
  const navigationRowHeight = () =>
    platform.idiom === 'terminal' ? (compact() ? 32 : 40) : sidebarRowHeight();
  const host = useHost();
  const listDockHeight = signal<number | null>(null);
  const listDockWidth = signal<number | null>(null);
  const sectionsHeight = signal<number | null>(null);
  const browserVisible = () => props.visible?.() ?? true;
  const sidebarWork = work ? createSidebarWorkSection(work, browserVisible) : null;
  const unreadSummary = computed<UnreadSummary>(() => {
    if (props.unread) return props.unread();
    return collectUnread(
      browser.sessions(),
      {
        isBaka: false,
        sessionId: props.bakaSession?.() ?? null,
        through: 0,
        readThrough: 0,
      },
      work?.nativeWorkers(host.rootId),
    );
  });
  const multiComputerUnread = computed(() => {
    const fleet = props.fleet;
    if (!fleet) return null;
    return collectMultiComputerUnreadTargets({
      localRootId: fleet.localRootId,
      localUnread: unreadSummary(),
      roots: fleet.roots(),
      remoteUnreadRows: fleet.catalog.unreadSessions?.() ?? [],
      bakaStates: fleet.catalog.bakaStates(),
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
      summary.baka !== null || summary.sessions.some((session) => Boolean(session.tailMessageId))
    );
  };
  const handleMarkAllRead = () => {
    const plan = multiComputerUnread();
    if (plan && props.fleet?.markReadTargets) {
      if (plan.includeLocal && (plan.localSessions.length > 0 || plan.localBaka !== null)) {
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
  const sortByGroup = () => sortMode() === 'group';
  const showProjectsSection = () =>
    platform.idiom !== 'terminal' && browser.filter() === 'all' && sortMode() === 'project';
  const showGroupsSection = () =>
    platform.idiom !== 'terminal' && browser.filter() === 'all' && sortMode() === 'group';
  const bubbledChildren = () =>
    platform.idiom === 'terminal' || browser.filter() !== 'all'
      ? []
      : (props.bubbledChildren?.() ?? []);
  const visibleSessions = computed(() => {
    const baka = props.bakaSession?.() ?? null;
    const loaded = browser.sessions();
    const merged =
      browser.filter() === 'all' && browser.scope().kind === 'all'
        ? mergeUnreadSessions(
            sortByGroup() ? mergeGroupedSessions(loaded, browser.groupedSessions()) : loaded,
            unreadSummary().sessions,
            bubbledChildren(),
          )
        : loaded;
    return workspaceSessions(
      merged,
      baka,
      browser.filter(),
      platform.idiom !== 'terminal',
      work?.nativeWorkers(host.rootId),
    );
  });
  const pendingCount = computed(() => {
    if (work) return work.attentionCount();
    const fleet = props.fleet;
    const localFromProp = props.bakaOpenChoicesCount?.();
    if (!fleet) return localFromProp ?? 0;
    const localCount =
      localFromProp ??
      (fleet.localRootId !== null
        ? (fleet.catalog.bakaStates().get(fleet.localRootId)?.openChoiceCount ?? 0)
        : 0);
    return countBakaOpenChoices({
      localRootId: fleet.localRootId,
      localOpenChoiceCount: localCount,
      roots: fleet.roots(),
      bakaStates: fleet.catalog.bakaStates(),
      computerFilter: fleet.computerFilter(),
    });
  });
  const bakaAvatarState = computed(() => {
    const fleet = props.fleet;
    const localBakaSession =
      props.bakaSelfSession?.() ??
      (browser.filter() === 'all'
        ? (() => {
            const bakaId = props.bakaSession?.() ?? null;
            return bakaId ? (browser.sessions().find((s) => s.id === bakaId) ?? null) : null;
          })()
        : null);
    if (work) {
      if (work.managerRootId() !== fleet?.localRootId) return work.avatar();
      return workbenchAvatar(
        work.items(),
        localBakaSession,
        unreadSummary().baka !== null && !bakaSelected(),
        props.bakaOpenChoicesCount?.(),
      );
    }
    const localWorkers = props.bakaActiveWorkers?.() ?? [];
    const localReceipts = props.bakaWorkerReceipts?.()?.values() ?? null;
    const localBakaUnread = unreadSummary().baka !== null;
    if (!fleet) {
      return deriveBakaAvatarState({
        localBakaSession,
        localWorkers,
        localReceipts,
        localOpenChoiceCount: props.bakaOpenChoicesCount?.() ?? 0,
        localBakaUnread,
        localBakaSelected: bakaSelected(),
      });
    }
    return deriveBakaAvatarState({
      localBakaSession,
      localWorkers,
      localReceipts,
      localOpenChoiceCount: props.bakaOpenChoicesCount?.(),
      localBakaUnread,
      fleet: {
        localRootId: fleet.localRootId,
        activeRootId: fleet.activeRootId(),
        roots: fleet.roots(),
        bakaStates: fleet.catalog.bakaStates(),
        computerFilter: fleet.computerFilter(),
        excludeUnreadRootId: bakaSelected() ? fleet.activeRootId() : null,
      },
    });
  });
  const appearance = () => work?.appearance() ?? defaultBakaAppearance;
  const bakaName = () => appearance().displayName || tr('Baka');
  const bakaUnread = computed(() => {
    const fleet = props.fleet;
    if (!fleet) return unreadSummary().baka !== null && !bakaSelected();
    return hasAnyBakaUnread({
      localRootId: fleet.localRootId,
      localBakaUnread: unreadSummary().baka !== null,
      roots: fleet.roots(),
      bakaStates: fleet.catalog.bakaStates(),
      computerFilter: work?.managerRootId() ?? fleet.computerFilter(),
      excludeRootId: bakaSelected() ? fleet.activeRootId() : null,
    });
  });
  const bakaSubtitle = () => {
    if (work && !work.online(work.managerRootId())) return tr('Offline');
    switch (bakaAvatarState()) {
      case 'failed':
        return tr('Failed');
      case 'waiting-for-you':
        return tr('Waiting for you');
      case 'thinking':
        return tr('Working');
      case 'has-news':
        return tr('New messages available');
      case 'idle':
        return work && pendingCount() > 0 ? tr('Waiting on you') : tr('Idle');
    }
  };
  const openBakaNav = (origin: string | null) => {
    if (work) work.openBaka();
    else if (props.fleet?.openBakaOn) props.fleet.openBakaOn();
    else props.openBaka?.(origin);
  };
  const openAutomationsNav = () => {
    if (work) work.openAutomations();
    else if (props.fleet?.openAutomationsOn) props.fleet.openAutomationsOn();
    else props.openAutomations?.();
  };
  const choosingWorkspace = signal(false);

  const addingProject = () => Boolean(props.addingProject?.());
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
  const runRemoteSessionAction = async (
    target: PendingRemoteAction,
    action: SessionAction,
  ): Promise<void> => {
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
    if (result.kind === 'updated' && action.kind === 'archive')
      showArchiveUndo(
        [sessionActionTarget(result.session)],
        (restore) => runRemoteSessionAction(target, restore),
        [],
        overlays,
      );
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
    ...(shouldShowCurrentWorkspaceScope(props.selected(), bakaSelected())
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
  const projectsById = computed(
    () => new Map(browser.projects().map((project) => [project.reference.id, project])),
  );
  type SessionDropTarget =
    | { kind: 'pin' }
    | { kind: 'unpin' }
    | { kind: 'group'; groupKey: string }
    | { kind: 'ungroup' }
    | { kind: 'row'; sessionId: string }
    | { kind: 'chat'; chat: ChatDropTarget };
  type ResolvedDropTarget =
    | { kind: 'chat'; chat: ChatDropTarget; label: string }
    | { kind: 'pin'; label: string }
    | { kind: 'unpin'; label: string }
    | { kind: 'group'; groupKey: string; logicalGroup: LogicalSessionGroup; label: string }
    | { kind: 'ungroup'; label: string };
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
      const extraUnread = browser.filter() === 'all' ? fleet.catalog.unreadSessions() : [];
      const extraGrouped = sortByGroup() ? fleet.catalog.groupedRows() : [];
      if (extraUnread.length === 0 && extraGrouped.length === 0) return baseRows;
      const seen = new Set(baseRows.map((row) => remoteRowKey(row.ref)));
      const extra: (typeof baseRows)[number][] = [];
      for (const row of extraUnread) {
        const key = remoteRowKey(row.ref);
        if (seen.has(key)) continue;
        seen.add(key);
        extra.push(row);
      }
      for (const row of extraGrouped) {
        const key = remoteRowKey(row.ref);
        if (seen.has(key)) continue;
        seen.add(key);
        extra.push(row);
      }
      return extra.length > 0 ? [...baseRows, ...extra] : baseRows;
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
  const groupsById = computed(() => new Map(groups().map((group) => [group.key, group])));
  const sessionGroupById = computed(() => {
    const map = new Map<string, UnifiedSidebarGroup>();
    for (const group of groups()) {
      for (const id of group.sessions) map.set(id, group);
    }
    return map;
  });
  const sessionKind = (id: string): SidebarStatusKind | null => {
    const entry = entriesByKey().get(id);
    const session = entry?.session ?? sessionsById().get(id);
    if (!session) return null;
    const known =
      entry && !entry.isLocal ? !entry.mirrored : !props.connectionLost() && !browser.error();
    if (known && session.activity === 'waiting') return 'blocked';
    if (known && (session.activity === 'working' || session.hasActiveChildren)) return 'working';
    return session.hasUnread ? 'unread' : null;
  };
  /** The most pressing thing folded groups hold. */
  const foldedKind = (...folded: UnifiedSidebarGroup[]): SidebarStatusKind | null => {
    const kinds = new Set(folded.flatMap((group) => group.sessions.map(sessionKind)));
    return (['blocked', 'working', 'unread'] as const).find((kind) => kinds.has(kind)) ?? null;
  };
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
    if (entry.session.archived || entry.session.kind !== 'agent' || groupBusy()) return false;
    if (entry.isLocal) return !props.connectionLost();
    return !entry.mirrored && isFleetRootConnected(entry.ref.rootId);
  };
  const resolveDropTarget = (data: SessionDropTarget): ResolvedDropTarget | null => {
    if (data.kind === 'chat') return { kind: 'chat', chat: data.chat, label: '' };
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
    if (!sortByGroup()) return null;
    const enclosing = sessionGroupById().get(data.sessionId);
    if (!enclosing) return null;
    if (enclosing.pinned) return { kind: 'pin', label: tr('Pinned') };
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
  const sessionDrop = createDropSession<UnifiedSessionEntry, SessionDropTarget>({
    measureTargets: async () => {
      const boxes = await Promise.all(
        (props.chats?.() ?? []).map(async (chat) => {
          const box = await chat.measure();
          return box
            ? {
                id: `chat:${chat.sessionId}`,
                data: { kind: 'chat' as const, chat },
                rect: {
                  left: box.x,
                  top: box.y,
                  width: box.width,
                  height: box.height,
                },
              }
            : null;
        }),
      );
      return boxes.filter((box) => box !== null);
    },
    canDrop: (entry, target) => {
      if (!canDragEntry(entry)) return false;
      const resolved = resolveDropTarget(target.data);
      if (!resolved) return false;
      if (resolved.kind === 'chat') return entry.session.id !== resolved.chat.sessionId;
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
      return entry.session.pinned || Boolean(entry.session.groupId);
    },
    onHoverDwell: (target) => {
      const resolved = resolveDropTarget(target.data);
      if (resolved?.kind !== 'group') return false;
      const key = resolved.groupKey;
      if (!collapsed().has(key)) return false;
      const next = new Set(collapsed());
      next.delete(key);
      collapsed.set(next);
      return true;
    },
    onDrop: (entry, target) => {
      const resolved = resolveDropTarget(target.data);
      if (!resolved) return;
      if (resolved.kind === 'chat') {
        resolved.chat.insert({
          id: entry.session.id,
          title: entry.session.title,
          kind: entry.session.kind,
          rootId: entry.ref.rootId,
          rootName: entry.root?.name,
        });
        return;
      }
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
  const bindDropTarget = (
    spec: () => {
      id: string;
      data: SessionDropTarget;
      meta?: { label?: string; priority?: number; clip?: string };
    } | null,
  ) => {
    const node = signal<ViewRef | null>(null);
    effect(() => {
      const current = node();
      const target = spec();
      if (!current || !target) return;
      sessionDrop.registerTarget(target.id, target.data, target.meta)(current);
    });
    return (el: ViewRef | null) => {
      node.set(el);
    };
  };
  const activeResolvedDropTarget = computed(() => {
    const target = sessionDrop.state()?.target;
    return target ? resolveDropTarget(target.data) : null;
  });
  const hoveredCustomGroupKey = () => {
    const resolved = activeResolvedDropTarget();
    return resolved?.kind === 'group' ? resolved.groupKey : null;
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
    if (roomActive() || automationsSelected() || work?.active()) return null;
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
  const showComputerFilter = () =>
    props.fleet !== undefined &&
    (hasMultipleComputers() ||
      props.fleet.localRootId === null ||
      props.fleet.computerFilter() !== null);
  const duplicateProjectNames = computed(() => duplicateProjectNameCounts(groups()));
  // While the pointer is on the sidebar nothing under it may change places.
  const sessionOrder = computed((previous?: ReadonlyMap<string, readonly string[]>) => {
    const hold = hovered() && !sessionDrop.state() ? previous : undefined;
    return new Map<string, readonly string[]>(
      groups().map((group) => {
        const known = hold?.get(group.key);
        const nestedChanged =
          known && group.nested.size > 0 && known.length !== group.sessions.length;
        return [
          group.key,
          known && !group.pinned && !nestedChanged
            ? holdOrder(known, group.sessions)
            : group.sessions,
        ];
      }),
    );
  });
  const rowIds = computed(() => {
    if (platform.idiom === 'terminal') {
      return choosingWorkspace()
        ? [...scopes().map((scope) => scope.id), 'action:add-project']
        : visibleSessions().map((session) => session.id);
    }
    if (conversationsCollapsed()) return [];
    const items: string[] = [];
    let needsGroupHeader = showGroupsSection();
    // Space, not a line, sets an open group apart; folded ones stay together.
    let previous: 'none' | 'folded' | 'open' = 'none';
    const appendGroupHeader = () => {
      if (previous !== 'none') items.push('gap:groups');
      previous = 'none';
      items.push('section:groups');
      if (
        !groups().some((group) => group.customGroup) &&
        allSessionGroupsLoaded() &&
        !browser.loading() &&
        !browser.error() &&
        !activeSessionGroupsError()
      )
        items.push('empty:groups');
      needsGroupHeader = false;
    };
    for (const group of groups()) {
      if (needsGroupHeader && !group.pinned) appendGroupHeader();
      const heading = `group:${group.key}`;
      const all = sessionOrder().get(group.key) ?? group.sessions;
      const folded = collapsed().has(group.key) || all.length === 0;
      if (previous === 'open' || (previous === 'folded' && !folded)) items.push(`gap:${group.key}`);
      previous = folded ? 'folded' : 'open';
      if (collapsed().has(group.key)) {
        items.push(heading);
        continue;
      }
      items.push(heading, ...all);
    }
    if (items.length === 0 && browser.loading()) return items;
    if (needsGroupHeader) appendGroupHeader();
    if (
      showProjectsSection() &&
      groups().every((group) => group.pinned) &&
      !browser.loading() &&
      !browser.hasMore() &&
      !browser.error() &&
      !browser.projectError()
    ) {
      items.push('empty:projects');
    }
    return items;
  });
  /** The group being read keeps its name at the top. */
  const stickyGroups = computed(() =>
    platform.idiom === 'terminal'
      ? []
      : rowIds().flatMap((id, index) => (id.startsWith('group:') ? [index] : [])),
  );
  /** The group whose name stays at the top while it covers rows of its own. */
  const coveringGroup = signal<string | null>(null);
  const findCoveringGroup = (visible: readonly { index: number }[]) => {
    const ids = rowIds();
    const first = Math.min(
      ...visible.map((row) => row.index).filter((index) => !ids[index]?.startsWith('group:')),
    );
    const covered = ids[first - 1];
    if (covered === undefined || covered.startsWith('group:') || covered.startsWith('gap:')) {
      coveringGroup.set(null);
      return;
    }
    const headers = stickyGroups();
    let lo = 0;
    let hi = headers.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (headers[mid]! < first) lo = mid + 1;
      else hi = mid;
    }
    coveringGroup.set(lo > 0 ? ids[headers[lo - 1]!]! : null);
  };
  const toggleGroup = (key: string) => {
    animateDisclosure();
    const next = new Set(collapsed());
    const folds = !next.delete(key);
    if (folds) next.add(key);
    const heading = `group:${key}`;
    const covering = folds && untracked(coveringGroup) === heading;
    collapsed.set(next);
    // Its rows above the view are gone: keep the pressed name where it is.
    if (covering)
      list?.scrollToIndex({ index: untracked(rowIds).indexOf(heading), animated: false });
  };
  const showLoadingMore = delayed(() => browser.loading() && rowIds().length > 0, LOADING_DELAY_MS);
  let selectSequence = 0;
  let hoverPrefetchTimer: ReturnType<typeof setTimeout> | undefined;
  const cancelHoverPrefetch = () => {
    if (hoverPrefetchTimer !== undefined) {
      clearTimeout(hoverPrefetchTimer);
      hoverPrefetchTimer = undefined;
    }
  };
  cleanup(cancelHoverPrefetch);
  const schedulePrefetch = (id: string) => {
    cancelHoverPrefetch();
    if (!props.prefetchSession || id === props.selected()) return;
    hoverPrefetchTimer = setTimeout(() => {
      hoverPrefetchTimer = undefined;
      if (alive && id !== props.selected()) props.prefetchSession?.(id);
    }, 80);
  };
  const prefetchNow = (id: string) => {
    cancelHoverPrefetch();
    if (!props.prefetchSession || id === props.selected()) return;
    props.prefetchSession(id);
  };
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
    list?.scrollTo({ y: 0, animated: false });
  };
  const chooseScope = (scope: BrowserScope) => {
    if (!alive) return;
    batch(() => {
      browser.setScope(scope);
      choosingWorkspace.set(false);
    });
    list?.scrollTo({ y: 0, animated: false });
    navigationTarget?.focus();
  };
  const escape = () => {
    if (actions()) return;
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
  const attachNavigation = (node: ViewRef) => {
    navigationTarget = node;
    focusBrowser();
  };
  effect(() => {
    if (props.focusRequest()) untracked(focusBrowser);
  });
  // Automatically load additional pages driven by visible-row progress and active paging
  // demand (scroll-to-end or underfilled viewport) so large collapsed/capped projects never
  // stall NSH List's onLoadMore on an unchanged row count.
  effect(() => {
    if (conversationsCollapsed() || !sortByGroup()) return;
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
    if (fleet.localRootId !== null)
      fleet.catalog.setLocalSessions(browser.sessions(), browser.groupedSessions());
  });
  const endRequest = signal<AutoLoadRequest<string> | null>(null);
  const useFleetPaging = () =>
    Boolean(props.fleet) && (hasMultipleComputers() || props.fleet?.localRootId === null);
  const pagingContextKey = () =>
    `${browser.scope()}:${browser.filter()}:${props.fleet?.computerFilter() ?? ''}`;
  const loadMore = () => {
    if (!choosingWorkspace() && !conversationsCollapsed()) {
      endRequest.set({
        startVisibleRows: rowIds().length,
        contextKey: pagingContextKey(),
        pagesWithoutProgress: 0,
      });
    }
  };
  effect(() => {
    if (conversationsCollapsed()) {
      endRequest.set(null);
      return;
    }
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
  const newConversation = () => {
    const fleet = props.fleet;
    if (fleet) {
      const activeRootId = fleet.activeRootId();
      if (roomActive() && activeRootId) return fleet.newConversationOn(activeRootId);
      const route = resolveNewConversationRoute({
        computerFilter: fleet.computerFilter(),
        activeRootId,
        localRootId: fleet.localRootId,
        roots: fleet.roots(),
        isWeb: platform.os === 'web',
      });
      if (!route) return;
      if (route.kind === 'on-root') {
        fleet.newConversationOn(route.rootId);
        return;
      }
    }
    inputAction(props.newConversation, props.selected())();
  };
  const pendingLabel = () =>
    appearance().displayName
      ? `${bakaName()} · ${tr('{count} waiting on you', { count: pendingCount() })}`
      : tr('Baka tasks needing attention', { count: pendingCount() });
  const unpinHovered = () => isDropTargetHovered('drop:conversations');
  const listContentStyle = () =>
    platform.idiom === 'terminal'
      ? undefined
      : isRtlLayout()
        ? { paddingLeft: sidebarPadding }
        : { paddingRight: sidebarPadding };
  const listScrollbarInset = () =>
    platform.idiom === 'terminal' ? undefined : isRtlLayout() ? { left: 2 } : { right: 2 };
  const listMarginEnd = platform.idiom === 'terminal' ? 0 : -sidebarPadding;
  const chatsContentHeight = () => {
    if (conversationsCollapsed()) return 0;
    let height = 0;
    for (const id of rowIds()) height += id.startsWith('gap:') ? sidebarGroupGap : rowHeight();
    return height || 120;
  };
  const bakaOffered = () => Boolean(work || props.openBaka || props.fleet?.openBakaOn);
  const sidebarSectionLayout = computed(() => {
    const roomWs = props.fleet?.roomWorkspace?.() ?? null;
    return {
      sectionGap: sidebarSectionGap,
      unfolded: sidebarWork?.unfolded() ?? false,
      tasks: {
        visible: bakaOffered(),
        expanded: Boolean(sidebarWork),
        headerHeight: bakaRowHeight,
        contentHeight: sidebarWork?.contentHeight() ?? 0,
      },
      rooms: {
        visible: Boolean(roomWs),
        expanded: roomWs?.navigationExpanded?.() ?? true,
        headerHeight: navigationRowHeight(),
        contentHeight: roomWs?.navigationContentHeight?.() ?? 0,
      },
      chats: {
        visible: true,
        expanded: !conversationsCollapsed(),
        headerHeight: navigationRowHeight(),
        contentHeight: chatsContentHeight(),
      },
    };
  });
  type SectionLayout = ReturnType<typeof sidebarSectionLayout>;
  type SectionHeights = { tasks: number; rooms: number; chats: number };
  const fitSections = (layout: SectionLayout): SectionHeights => {
    const available = sectionsHeight();
    if (available === null) {
      return {
        tasks: layout.tasks.expanded ? Math.min(layout.tasks.contentHeight, 240) : 0,
        rooms: layout.rooms.expanded ? Math.min(layout.rooms.contentHeight, 160) : 0,
        chats: 0,
      };
    }
    const heights = allocateSidebarSectionHeights({
      availableHeight: available,
      ...layout,
      // The list below scrolls anyway; it only has to stay usable before the others are cut. A
      // list someone just unfolded above needs the room, or its rows open out of sight.
      chats: {
        ...layout.chats,
        contentHeight: Math.min(
          layout.chats.contentHeight,
          sidebarRowHeight() * (layout.unfolded ? 3 : 6),
        ),
      },
    });
    if (!layout.chats.expanded) return heights;
    // A cut list ends in the middle of a row, so the row edge never hides that it goes on.
    const cut = (height: number, content: number) => {
      const row = sidebarRowHeight();
      const rows = Math.floor((height - row * 0.6) / row);
      return height >= content || rows < 1 ? height : Math.round((rows + 0.6) * row);
    };
    return {
      ...heights,
      tasks: cut(heights.tasks, layout.tasks.contentHeight),
      rooms: cut(heights.rooms, layout.rooms.contentHeight),
    };
  };
  // Pressing a section's name must leave it where it is, so while the pointer is on the sidebar the
  // sections above the one that changed keep their height; they settle once it leaves.
  const sections = computed(
    (previous?: { layout: SectionLayout; heights: SectionHeights; available: number | null }) => {
      const layout = sidebarSectionLayout();
      const available = sectionsHeight();
      const heights = fitSections(layout);
      const same = (key: 'tasks' | 'rooms') =>
        previous!.layout[key].expanded === layout[key].expanded &&
        previous!.layout[key].contentHeight === layout[key].contentHeight;
      if (hovered() && previous?.available === available && available !== null && same('tasks')) {
        heights.tasks = previous.heights.tasks;
        const room =
          available -
          heights.tasks -
          layout.tasks.headerHeight -
          layout.rooms.headerHeight -
          layout.chats.headerHeight -
          sidebarSectionGap * 2;
        heights.rooms = Math.max(
          0,
          Math.min(same('rooms') ? previous.heights.rooms : heights.rooms, room),
        );
      }
      return { layout, heights, available };
    },
  );
  const sectionHeights = () => sections().heights;
  const leaveSidebar = () => {
    const held = untracked(sectionHeights);
    hovered.set(false);
    const fresh = untracked(() => fitSections(sidebarSectionLayout()));
    if (fresh.tasks !== held.tasks || fresh.rooms !== held.rooms) animateDisclosure();
  };
  const chatsHeader = () => (
    <View style={{ flexShrink: 0 }}>
      <If when={platform.idiom !== 'terminal'}>
        <If
          when={browser.filter() === 'all'}
          else={
            <Button
              emphasis="subtle"
              surface="canvas"
              accessibilityLabel={tr('Show active conversations')}
              onPress={() => chooseFilter('all')}
              style={{
                ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
                flexDirection: 'row',
                justifyContent: 'flex-start',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                paddingVertical: 0,
                minHeight: navigationRowHeight(),
                height: navigationRowHeight(),
                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
              }}
              focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
            >
              <Icon name="back" size={sidebarIconSize()} color={canvasText().secondary} />
              <Text
                style={{
                  color: canvasText().text,
                  fontSize: FONT_SIZES.secondary,
                  fontWeight: FONT_WEIGHTS.medium,
                }}
              >
                {browser.filter() === 'needs_you' ? tr('Needs you') : tr('Archived')}
              </Text>
            </Button>
          }
        >
          <View
            ref={sessionDrop.registerTarget(
              'drop:conversations',
              { kind: 'unpin' },
              { label: tr('Unpin'), priority: 10, clip: 'list' },
            )}
            style={{
              flexDirection: 'row',
              alignItems: 'center',
              height: navigationRowHeight(),
              gap: 2,
              borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
              backgroundColor: unpinHovered()
                ? useResolvedTheme().surfaces.canvas.states.selected
                : 'transparent',
            }}
          >
            <View style={{ flex: 1, minWidth: 54 }}>
              <ContextMenu
                offset={4}
                margin={8}
                popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
                trigger={
                  <Button
                    emphasis="subtle"
                    surface="canvas"
                    accessibilityLabel={tr(
                      conversationsCollapsed() ? 'Expand {name}' : 'Collapse {name}',
                      { name: tr('Conversations') },
                    )}
                    expanded={!conversationsCollapsed()}
                    onPress={() => {
                      animateDisclosure();
                      sidebarPreferences.setConversationsCollapsed(!conversationsCollapsed());
                    }}
                    style={{
                      flexDirection: 'row',
                      alignItems: 'center',
                      justifyContent: 'flex-start',
                      gap: 6,
                      minHeight: navigationRowHeight(),
                      height: navigationRowHeight(),
                      paddingHorizontal: 8,
                      paddingVertical: 0,
                      borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
                    }}
                    focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                  >
                    <Text
                      role="header"
                      style={{
                        ...sidebarSectionHeaderStyle(),
                        color: canvasText().muted,
                        ...singleLineText,
                        flexShrink: 1,
                      }}
                    >
                      {tr('Chats')}
                    </Text>
                    <SidebarSectionChevron open={!conversationsCollapsed()} />
                    <If when={conversationsCollapsed() ? foldedKind(...groups()) : null}>
                      {(kind) => (
                        <SidebarStatusMark kind={kind} visible={browserVisible} size={14} />
                      )}
                    </If>
                  </Button>
                }
              >
                <MenuItem
                  accessibilityLabel={tr('Needs you')}
                  onSelect={() => chooseFilter('needs_you')}
                >
                  <Icon name="inbox" size={14} color={floatingText().secondary} />
                  <Text
                    style={{
                      ...resolveSidebarLabelStyle(useResolvedTheme()),
                      color: floatingText().text,
                    }}
                  >
                    {tr('Needs you')}
                  </Text>
                </MenuItem>
                <MenuItem
                  accessibilityLabel={tr('Show archived conversations')}
                  onSelect={() => browser.setFilter('archived')}
                >
                  <Icon name="archive" size={14} color={floatingText().secondary} />
                  <Text
                    style={{
                      ...resolveSidebarLabelStyle(useResolvedTheme()),
                      color: floatingText().text,
                    }}
                  >
                    {tr('Show archived conversations')}
                  </Text>
                </MenuItem>
              </ContextMenu>
            </View>
            <ConversationSortSelect />
            <If when={showProjectsSection()}>
              <Button
                emphasis="subtle"
                surface="canvas"
                pressScale="icon"
                accessibilityLabel={tr('Add project')}
                tooltip={
                  <Tooltip content={addingProject() ? tr('Adding project…') : tr('Add project')} />
                }
                disabled={
                  !props.addProject ||
                  addingProject() ||
                  Boolean(props.projectActionBusy?.()) ||
                  props.connectionLost()
                }
                onPress={props.addProject ? inputAction(props.addProject, null) : undefined}
                style={sidebarActionStyle()}
                hoverStyle={{ backgroundColor: useResolvedTheme().surfaces.canvas.states.quiet }}
                activeStyle={{ backgroundColor: useResolvedTheme().surfaces.canvas.states.press }}
                focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                disabledStyle={resolveDisabledStyle(useResolvedTheme())}
              >
                <If
                  when={addingProject()}
                  else={<Icon name="folderPlus" size={14} color={canvasText().muted} />}
                >
                  <LoadingIndicator size={12} label={tr('Adding project…')} />
                </If>
              </Button>
            </If>
            <Button
              emphasis="subtle"
              surface="canvas"
              pressScale="icon"
              accessibilityLabel={tr('New conversation')}
              tooltip={<Tooltip content={`${tr('New conversation')} · ${keymap.label('mod+n')}`} />}
              disabled={props.switching()}
              onPress={newConversation}
              style={sidebarActionStyle()}
              focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
            >
              <Icon name="plus" size={14} color={canvasText().muted} />
            </Button>
          </View>
        </If>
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
    </View>
  );
  const bakaOffline = () => Boolean(work && !work.online(work.managerRootId()));
  const bakaRow = () => {
    const t = () => useResolvedTheme();
    const sel = () => sidebarSelectedColors();
    const activeSurface = () =>
      (bakaSelected() && sel().usesSheet ? 'sheet' : 'canvas') as 'sheet' | 'canvas';
    return (
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          borderRadius: resolveThemeNominalRadius(t(), CONTROL_RADIUS),
          ...(bakaSelected() ? resolveSidebarSelectedRowStyle(t()) : {}),
        }}
        hoverStyle={
          bakaSelected()
            ? { backgroundColor: sel().hoverBg }
            : { backgroundColor: t().surfaces.canvas.states.quiet }
        }
      >
        <Button
          emphasis="subtle"
          surface={activeSurface()}
          accessibilityLabel={
            appearance().displayName
              ? `${bakaName()} · ${bakaSubtitle()}`
              : tr(bakaAvatarStatusKey(bakaAvatarState()))
          }
          accessibilityState={{ current: bakaSelected() ? 'page' : undefined }}
          tooltip={
            t().terminal ? undefined : <Tooltip content={bakaSubtitle()} placement="right" />
          }
          disabled={props.switching()}
          onPress={inputAction(openBakaNav, props.selected())}
          style={{
            flex: 1,
            minWidth: 0,
            flexDirection: 'row',
            gap: SIDEBAR_MARK_GAP,
            alignItems: 'center',
            justifyContent: 'flex-start',
            paddingHorizontal: 8,
            paddingVertical: 0,
            minHeight: t().terminal ? navigationRowHeight() : bakaRowHeight,
            height: t().terminal ? navigationRowHeight() : bakaRowHeight,
            borderRadius: resolveThemeNominalRadius(t(), CONTROL_RADIUS),
          }}
          hoverStyle={
            bakaSelected() ? { backgroundColor: sel().hoverBg } : { backgroundColor: 'transparent' }
          }
          activeStyle={
            bakaSelected()
              ? { backgroundColor: sel().pressBg }
              : { backgroundColor: t().surfaces.canvas.states.press }
          }
          focusVisibleStyle={
            t().terminal ? { backgroundColor: t().colors.pressed } : resolveFocusRingStyle(t())
          }
          disabledStyle={resolveDisabledStyle(t())}
        >
          <View style={t().terminal ? undefined : { marginHorizontal: -2 }}>
            <BakaSidebarAvatar
              appearance={appearance()}
              state={bakaAvatarState}
              selected={bakaSelected}
              size={() => (t().terminal ? sidebarIconSize() : 24)}
              cutoutColor={() => (bakaSelected() ? sel().restBg : t().surfaces.canvas.background)}
              visible={browserVisible}
            />
          </View>
          <Text
            style={{
              ...resolveSidebarLabelStyle(t()),
              ...singleLineText,
              flexShrink: 1,
              minWidth: 0,
              color: bakaSelected() ? sel().textColor : canvasText().text,
              fontWeight: FONT_WEIGHTS.semibold,
            }}
          >
            {bakaName()}
          </Text>
          <If when={!t().terminal && bakaOffline()}>
            <Text
              style={{
                ...resolveMenuDetailTextStyle(t()),
                ...singleLineText,
                color: bakaSelected() ? sel().mutedColor : canvasText().muted,
              }}
            >
              {tr('Offline')}
            </Text>
          </If>
          <If when={!t().terminal && bakaAvatarState() !== 'has-news' && bakaUnread()}>
            <SidebarStatusMark kind={() => 'unread'} size={14} selected={bakaSelected} />
          </If>
        </Button>
        <If
          when={!t().terminal && sidebarWork}
          else={
            <If when={pendingCount() > 0}>
              <Button
                emphasis="subtle"
                surface={activeSurface()}
                accessibilityLabel={pendingLabel()}
                tooltip={<Tooltip content={pendingLabel()} />}
                disabled={props.switching()}
                onPress={inputAction(openBakaNav, props.selected())}
                style={{
                  minHeight: navigationRowHeight(),
                  height: navigationRowHeight(),
                  paddingHorizontal: 8,
                  paddingVertical: 0,
                  justifyContent: 'center',
                  borderRadius: resolveThemeNominalRadius(t(), CONTROL_RADIUS),
                }}
                hoverStyle={
                  bakaSelected()
                    ? { backgroundColor: sel().hoverBg }
                    : { backgroundColor: t().surfaces.canvas.states.hover }
                }
                activeStyle={
                  bakaSelected()
                    ? { backgroundColor: sel().pressBg }
                    : { backgroundColor: t().surfaces.canvas.states.press }
                }
                focusVisibleStyle={resolveFocusRingStyle(t())}
              >
                <Text
                  style={{
                    color: bakaSelected() ? sel().warningColor : canvasText().warning,
                    fontSize: FONT_SIZES.small,
                    fontWeight: FONT_WEIGHTS.semibold,
                    fontVariant: ['tabular-nums'],
                  }}
                >
                  {formatCount(pendingCount())}
                </Text>
              </Button>
            </If>
          }
        >
          {sidebarWork!.boardButton()}
        </If>
      </View>
    );
  };
  const conversations = () => (
    <>
      <If when={platform.idiom === 'terminal'}>
        <View style={{ gap: 8 }}>
          <Button
            emphasis="subtle"
            surface="canvas"
            accessibilityLabel={tr('New conversation')}
            disabled={props.switching()}
            onPress={newConversation}
            style={{
              backgroundColor: useResolvedTheme().colors.raised,
              borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
              paddingHorizontal: 8,
              paddingVertical: 0,
              minHeight: navigationRowHeight(),
              height: navigationRowHeight(),
              flexDirection: 'row',
              justifyContent: 'flex-start',
              gap: 8,
              alignItems: 'center',
            }}
            hoverStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
            activeStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
            focusVisibleStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
            disabledStyle={resolveDisabledStyle(useResolvedTheme())}
          >
            <Icon name="squarePen" size={sidebarIconSize()} color={canvasText().secondary} />
            <Text
              style={{
                ...resolveSidebarLabelStyle(useResolvedTheme()),
                ...singleLineText,
                color: canvasText().text,
                flex: 1,
              }}
            >
              {tr('New conversation')}
            </Text>
          </Button>
          <Button
            emphasis="subtle"
            surface="canvas"
            accessibilityLabel={tr('Choose workspace scope')}
            ref={attachNavigation}
            onPress={inputAction(toggleScopes, null)}
            style={{
              ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
              flexDirection: 'row',
              justifyContent: 'flex-start',
              alignItems: 'center',
              gap: 8,
            }}
            hoverStyle={{ backgroundColor: useResolvedTheme().colors.raised }}
            activeStyle={{ backgroundColor: useResolvedTheme().colors.pressed }}
            focusVisibleStyle={
              useResolvedTheme().terminal
                ? { backgroundColor: useResolvedTheme().colors.pressed }
                : resolveFocusRingStyle(useResolvedTheme())
            }
          >
            <Icon name="folder" color={canvasText().secondary} />
            <Text
              style={[
                { color: canvasText().secondary, flex: 1, fontSize: FONT_SIZES.secondary },
                { numberOfLines: 1 },
              ]}
            >
              {scopeLabel()}
            </Text>
            <Icon name="down" color={canvasText().secondary} />
          </Button>
          <If when={bakaOffered()}>{bakaRow()}</If>
          <Button
            emphasis="subtle"
            surface="canvas"
            accessibilityLabel={tr('Search conversations')}
            onPress={inputAction(props.search, props.selected())}
            style={{
              ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
              flexDirection: 'row',
              justifyContent: 'flex-start',
              alignItems: 'center',
              paddingHorizontal: 8,
              paddingVertical: 0,
              gap: 8,
              minHeight: navigationRowHeight(),
              height: navigationRowHeight(),
              backgroundColor: useResolvedTheme().colors.background,
              borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
            }}
            focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
          >
            <Icon name="search" size={sidebarIconSize()} color={canvasText().secondary} />
            <Text
              style={{
                ...resolveSidebarLabelStyle(useResolvedTheme()),
                ...singleLineText,
                color: canvasText().muted,
                flex: 1,
              }}
            >
              {tr('Search titles and messages…')}
            </Text>
          </Button>
          <If when={browser.filter() !== 'archived'}>
            <Button
              emphasis="subtle"
              surface="canvas"
              accessibilityLabel={tr('Waiting for you')}
              selected={browser.filter() === 'needs_you'}
              onPress={inputAction(
                chooseFilter,
                browser.filter() === 'needs_you' ? 'all' : 'needs_you',
              )}
              style={{
                ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
                flexDirection: 'row',
                justifyContent: 'flex-start',
                alignItems: 'center',
                gap: 8,
                paddingHorizontal: 8,
                paddingVertical: 0,
                minHeight: navigationRowHeight(),
                height: navigationRowHeight(),
                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
                backgroundColor:
                  browser.filter() === 'needs_you'
                    ? useResolvedTheme().colors.raised
                    : 'transparent',
              }}
              focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
            >
              <Icon
                name="inbox"
                size={sidebarIconSize()}
                color={
                  browser.filter() === 'needs_you' ? canvasText().text : canvasText().secondary
                }
                filled={browser.filter() === 'needs_you'}
              />
              <Text
                style={{
                  ...resolveSidebarLabelStyle(useResolvedTheme()),
                  color: navText(),
                  flex: 1,
                }}
              >
                {tr('Waiting for you')}
              </Text>
              <Text style={{ color: canvasText().secondary, fontVariant: ['tabular-nums'] }}>
                {browser.needsYouCount()}
              </Text>
            </Button>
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
            backgroundColor: useResolvedTheme().colors.background,
            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
          }}
        >
          <Button
            emphasis="subtle"
            surface="canvas"
            selected={browser.filter() === 'all'}
            accessibilityLabel={tr('Show active conversations')}
            style={{
              ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
              flex: 1,
              alignItems: 'center',
              paddingHorizontal: 8,
              backgroundColor:
                browser.filter() === 'all' ? useResolvedTheme().colors.raised : 'transparent',
            }}
            focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
            onPress={inputAction(chooseFilter, 'all')}
          >
            <Text
              style={{
                color: browser.filter() === 'all' ? canvasText().text : canvasText().muted,
              }}
            >
              {tr('Active')}
            </Text>
          </Button>
          <Button
            emphasis="subtle"
            surface="canvas"
            selected={browser.filter() === 'archived'}
            accessibilityLabel={tr('Show archived conversations')}
            style={{
              ...resolveControlStyle(useResolvedTheme(), { touch: isTouchIdiom() }),
              flex: 1,
              alignItems: 'center',
              paddingHorizontal: 8,
              backgroundColor:
                browser.filter() === 'archived' ? useResolvedTheme().colors.raised : 'transparent',
            }}
            focusVisibleStyle={resolveControlFocusStyle(useResolvedTheme())}
            onPress={inputAction(chooseFilter, 'archived')}
          >
            <Text
              style={{
                color: browser.filter() === 'archived' ? canvasText().text : canvasText().muted,
              }}
            >
              {tr('Archived')}
            </Text>
          </Button>
        </View>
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
            ...(resolved?.kind === 'chat'
              ? {
                  zone: {
                    rect: s.target!.rect,
                    label: tr('Drop to reference {label}', { label: s.label }),
                  },
                }
              : {
                  targetLabel: resolved?.label ?? s.target?.label,
                  lit: s.target?.rect,
                }),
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
            height: navigationRowHeight(),
            marginBottom: 6,
            paddingHorizontal: 8,
            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
            borderWidth: useResolvedTheme().geometry.lineWidth,
            borderStyle: isDropTargetHovered('drop:pin-banner') ? 'solid' : 'dashed',
            borderColor: isDropTargetHovered('drop:pin-banner')
              ? useResolvedTheme().colors.accent
              : useResolvedTheme().surfaces.canvas.border,
            backgroundColor: isDropTargetHovered('drop:pin-banner')
              ? useResolvedTheme().surfaces.canvas.states.selected
              : useResolvedTheme().surfaces.canvas.states.quiet,
            flexDirection: 'row',
            alignItems: 'center',
            gap: 8,
          }}
        >
          <Icon
            name="pin"
            size={sidebarIconSize()}
            color={
              isDropTargetHovered('drop:pin-banner') ? canvasText().accent : canvasText().muted
            }
          />
          <Text
            style={{
              ...resolveSecondaryTextStyle(useResolvedTheme()),
              color: isDropTargetHovered('drop:pin-banner')
                ? canvasText().accent
                : canvasText().secondary,
              fontWeight: FONT_WEIGHTS.medium,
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
        <View
          testID="sidebar-sections"
          style={{
            flex: 1,
            minHeight: 0,
            gap: platform.idiom === 'terminal' ? 0 : sidebarSectionGap,
          }}
          onLayout={({ bounds }) => sectionsHeight.set(bounds.size.height)}
        >
          <If when={platform.idiom !== 'terminal' && bakaOffered()}>
            <View
              testID="sidebar-baka"
              style={{
                flexShrink: 0,
                borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
                backgroundColor: useResolvedTheme().surfaces.canvas.states.quiet,
              }}
            >
              {bakaRow()}
              {sidebarWork?.render(() => sectionHeights().tasks)}
            </View>
          </If>
          <If when={platform.idiom !== 'terminal'}>
            {props.fleet?.roomWorkspace?.()?.navigation({
              visible: browserVisible,
              contentHeight: () => sectionHeights().rooms,
              contentStyle: listContentStyle,
              scrollbarInset: listScrollbarInset,
              listMarginEnd,
            })}
          </If>
          <View
            testID="sidebar-chats-section"
            style={
              platform.idiom !== 'terminal' && conversationsCollapsed()
                ? { flexShrink: 0 }
                : { flex: 1, minHeight: 0 }
            }
          >
            <If when={platform.idiom !== 'terminal'}>{chatsHeader()}</If>
            <If when={platform.idiom === 'terminal' || !conversationsCollapsed()}>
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
                stickyHeaderIndices={stickyGroups()}
                viewabilityConfig={{
                  itemVisibleThreshold: 1,
                  viewportInset: { top: navigationRowHeight() },
                }}
                onViewableItemsChange={({ viewableItems }) => findCoveringGroup(viewableItems)}
                fadingEdgeLength={platform.idiom === 'terminal' ? undefined : { end: 24 }}
                header={platform.idiom === 'terminal' ? chatsHeader : undefined}
                footer={() => (
                  <If when={showLoadingMore()}>
                    <LoadingIndicator />
                  </If>
                )}
                // The scrollbar floats over the list's trailing edge; reach into the
                // sidebar padding so it runs there, clear of the rows' times and buttons,
                // and 2pt in from the edge, clear of the docked sidebar's resize handle.
                contentStyle={listContentStyle()}
                scrollbarInset={listScrollbarInset()}
                estimatedItemSize={rowHeight()}
                empty={() => (
                  <If when={!conversationsCollapsed()}>
                    <View
                      style={{
                        paddingVertical: platform.idiom === 'terminal' ? 8 : 12,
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
                              <Text
                                style={{
                                  color: useResolvedTheme().surfaces.canvas.foregrounds.muted,
                                }}
                              >
                                {browser.filter() === 'archived'
                                  ? tr('No archived conversations.')
                                  : browser.filter() === 'needs_you'
                                    ? tr('No pending requests')
                                    : tr('No conversations yet.')}
                              </Text>
                              <If
                                when={
                                  browser.filter() === 'all' && Boolean(props.importConversation)
                                }
                              >
                                <Button
                                  testID="sidebar-empty-import-conversation"
                                  emphasis="subtle"
                                  surface="canvas"
                                  accessibilityLabel={tr('Import conversation…')}
                                  disabled={props.switching()}
                                  onPress={() => {
                                    const filter = props.fleet?.computerFilter();
                                    props.importConversation?.(
                                      filter ? { rootId: filter } : undefined,
                                    );
                                  }}
                                  style={{
                                    ...resolveControlStyle(useResolvedTheme(), {
                                      touch: isTouchIdiom(),
                                    }),
                                    minHeight: 32,
                                    height: 32,
                                    paddingHorizontal: 12,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(
                                      useResolvedTheme(),
                                      CONTROL_RADIUS,
                                    ),
                                    borderWidth: useResolvedTheme().geometry.lineWidth,
                                    borderColor: useResolvedTheme().surfaces.canvas.border,
                                    flexDirection: 'row',
                                    alignItems: 'center',
                                    gap: 6,
                                  }}
                                >
                                  <Icon name="download" size={14} color={canvasText().secondary} />
                                  <Text
                                    style={{
                                      fontSize: FONT_SIZES.secondary,
                                      color: canvasText().secondary,
                                      fontWeight: FONT_WEIGHTS.medium,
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
                  </If>
                )}
                onLayout={({ bounds: frame }) => viewportHeight.set(frame.size.height)}
                onLoadMore={loadMore}
                style={{
                  flex: 1,
                  minHeight: 0,
                  marginEnd: listMarginEnd,
                }}
                accessibilityLabel={
                  choosingWorkspace() ? tr('Workspace scopes') : tr('Conversations')
                }
              >
                {(key) => {
                  type RowKind =
                    | 'scope-add'
                    | 'scope-item'
                    | 'empty'
                    | 'empty-projects'
                    | 'section-groups'
                    | 'empty-groups'
                    | 'gap'
                    | 'group-time'
                    | 'group-ungrouped'
                    | 'group-custom'
                    | 'group-pinned'
                    | 'group-project'
                    | 'session';
                  const rowKind = computed<RowKind>(() => {
                    const currentKey = key();
                    if (choosingWorkspace()) {
                      if (currentKey === 'action:add-project') return 'scope-add';
                      return scopesById().has(currentKey) ? 'scope-item' : 'empty';
                    }
                    if (currentKey === 'empty:projects') return 'empty-projects';
                    if (currentKey.startsWith('gap:')) return 'gap';
                    if (currentKey === 'section:groups') return 'section-groups';
                    if (currentKey === 'empty:groups') return 'empty-groups';
                    if (currentKey.startsWith('group:')) {
                      const g = groupsById().get(currentKey.slice('group:'.length));
                      if (!g) return 'empty';
                      if (g.key.startsWith('time:')) return 'group-time';
                      if (g.key === 'ungrouped') return 'group-ungrouped';
                      if (g.customGroup) return 'group-custom';
                      return g.pinned ? 'group-pinned' : 'group-project';
                    }
                    return 'session';
                  });
                  const currentGroupKey = () =>
                    key().startsWith('group:') ? key().slice('group:'.length) : '';
                  const currentGroup = () => groupsById().get(currentGroupKey());
                  const RegularGroupRow = (rowProps: { pinned: boolean }) => {
                    const pinned = rowProps.pinned;
                    const initialGroup = untracked(currentGroup);
                    if (!initialGroup) return <View />;
                    const group = () => currentGroup() ?? initialGroup;
                    const open = () => !collapsed().has(group().key);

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
                    const projectRow = () => !pinned && showProjectsSection();
                    const computerPlacement = computed(() =>
                      projectComputerPlacement(
                        group().name,
                        projectRow() ? group().headerComputer : null,
                      ),
                    );
                    const groupHeight = () => {
                      const subtitle = computerPlacement() === 'subtitle';
                      if (platform.idiom === 'terminal') return subtitle ? 48 : 32;
                      if (!subtitle) return navigationRowHeight();
                      return sidebarRowHeight() > 36 ? 46 : 42;
                    };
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
                            ...unreadSummary().sessions.filter(
                              (session) => session.kind !== 'room',
                            ),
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
                        remoteRows: [
                          ...fleet.catalog.unreadSessions(),
                          ...fleet.catalog.merged().rows,
                        ],
                        bakaStates: fleet.catalog.bakaStates(),
                      });
                    };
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
                    const dropId = () => `drop:group:${group().key}`;
                    const groupDropHovered = () =>
                      isDropTargetHovered(dropId()) ||
                      (pinned && activeResolvedDropTarget()?.kind === 'pin');
                    const groupHovered = signal(false);
                    const groupFocusedWithin = signal(false);
                    const createMenuOpen = signal(false);
                    effect(() => {
                      key();
                      groupHovered.set(false);
                      groupFocusedWithin.set(false);
                      createMenuOpen.set(false);
                    });
                    const showCreateAction = () =>
                      isTouchIdiom() || groupHovered() || groupFocusedWithin() || createMenuOpen();
                    // The status gives way to the button that comes up in its place.
                    const createCovers = () => canCreate() && showCreateAction();
                    const markShown = () => isTouchIdiom() || !createCovers();
                    const duplicateParent = () =>
                      projectRow() &&
                      computerPlacement() === 'none' &&
                      (duplicateProjectNames().get(group().name.toLowerCase()) ?? 0) > 1
                        ? projectParentFolder(group().path)
                        : null;
                    const row = (
                      <View
                        ref={bindDropTarget(() => ({
                          id: dropId(),
                          data: { kind: pinned ? 'pin' : 'unpin' },
                          meta: {
                            label: pinned ? tr('Pinned') : tr('Unpin'),
                            priority: 10,
                            clip: 'list',
                          },
                        }))}
                        onMouseEnter={() => groupHovered.set(true)}
                        onMouseLeave={() => groupHovered.set(false)}
                        onFocusIn={() => groupFocusedWithin.set(true)}
                        onFocusOut={() => groupFocusedWithin.set(false)}
                        style={{
                          flexDirection: 'row',
                          alignItems: 'center',
                          height: groupHeight(),
                          borderRadius: resolveThemeNominalRadius(
                            useResolvedTheme(),
                            CONTROL_RADIUS,
                          ),
                          ...groupDropStyle(groupDropHovered()),
                        }}
                      >
                        <Button
                          emphasis="subtle"
                          surface="canvas"
                          accessibilityLabel={tr(open() ? 'Collapse {name}' : 'Expand {name}', {
                            name: group().name,
                          })}
                          tooltip={
                            duplicateParent() && group().path ? (
                              <Tooltip content={group().path!} />
                            ) : undefined
                          }
                          expanded={open()}
                          onPress={inputAction(toggleGroup, group().key)}
                          style={{
                            flex: 1,
                            minWidth: 0,
                            minHeight: groupHeight(),
                            height: groupHeight(),
                            flexDirection: 'column',
                            alignItems: 'stretch',
                            justifyContent: 'center',
                            gap: 1,
                            paddingVertical: 0,
                            paddingStart: 8,
                            paddingEnd: createCovers()
                              ? Math.max(32, sidebarActionStyle().width)
                              : 8,
                            borderRadius: resolveThemeNominalRadius(
                              useResolvedTheme(),
                              CONTROL_RADIUS,
                            ),
                          }}
                          focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                        >
                          <View
                            style={{
                              flexDirection: 'row',
                              alignItems: 'center',
                              gap: SIDEBAR_MARK_GAP,
                            }}
                          >
                            <If when={projectRow()}>
                              <GroupFolder open={open()} />
                            </If>
                            <Text
                              role={pinned ? 'header' : undefined}
                              style={[
                                projectRow()
                                  ? {
                                      ...resolveSidebarLabelStyle(useResolvedTheme()),
                                      fontWeight: FONT_WEIGHTS.medium,
                                      color:
                                        foldedKind(group()) || open()
                                          ? canvasText().text
                                          : canvasText().secondary,
                                    }
                                  : {
                                      ...sidebarSectionHeaderStyle(),
                                      color: canvasText().muted,
                                    },
                                { ...singleLineText, flexShrink: 1, minWidth: 0 },
                              ]}
                            >
                              {duplicateParent()
                                ? `${group().name} · ${duplicateParent()}`
                                : group().name}
                            </Text>
                            <If when={computerPlacement() === 'inline'}>
                              <Icon name="globe" size={11} color={canvasText().muted} />
                            </If>
                            <If when={!projectRow() && !open()}>
                              <Icon name="right" size={12} color={canvasText().muted} />
                            </If>
                            <If when={!open() && markShown() ? foldedKind(group()) : null}>
                              {(kind) => (
                                <>
                                  <View style={{ flex: 1 }} />
                                  <SidebarStatusMark kind={kind} visible={browserVisible} />
                                </>
                              )}
                            </If>
                          </View>
                          <If
                            when={
                              computerPlacement() === 'subtitle' ? group().headerComputer : null
                            }
                          >
                            {(computer) => (
                              <View
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  gap: 4,
                                  paddingStart: nestInset,
                                }}
                              >
                                <Icon
                                  name={computer().rootKind === 'wsl' ? 'terminal' : 'globe'}
                                  size={11}
                                  color={
                                    computer().offline ? canvasText().warning : canvasText().muted
                                  }
                                />
                                <Text
                                  style={{
                                    ...resolveMenuDetailTextStyle(useResolvedTheme()),
                                    ...singleLineText,
                                    color: computer().offline
                                      ? canvasText().warning
                                      : canvasText().muted,
                                    flex: 1,
                                    minWidth: 0,
                                  }}
                                >
                                  {computer().name}
                                </Text>
                              </View>
                            )}
                          </If>
                        </Button>
                        <If when={canCreate()}>
                          <View
                            style={[
                              {
                                position: 'absolute',
                                end: isTouchIdiom() ? 0 : 3,
                                top: 0,
                                bottom: 0,
                                justifyContent: 'center',
                              },
                              { pointerEvents: showCreateAction() ? 'box-none' : 'none' },
                            ]}
                          >
                            <If
                              when={connectedCheckouts().length > 1 && props.fleet !== undefined}
                              else={
                                <Button
                                  emphasis="subtle"
                                  surface="canvas"
                                  accessibilityLabel={tr('New conversation in {name}', {
                                    name: group().name,
                                  })}
                                  tooltip={
                                    <Tooltip
                                      content={tr('New conversation in {name}', {
                                        name: group().name,
                                      })}
                                    />
                                  }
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
                                    ...sidebarActionStyle(),
                                    opacity: showCreateAction() ? 1 : 0,
                                    transitionProperty: 'opacity',
                                    transitionDuration: reduceMotion() ? 0 : 120,
                                    transitionTimingFunction: 'ease-out',
                                  }}
                                  focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                  disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                                >
                                  <Icon name="squarePen" size={14} color={canvasText().muted} />
                                </Button>
                              }
                            >
                              <Menu
                                offset={4}
                                margin={8}
                                align="end"
                                popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
                                onOpenChange={({ open: menuOpen }) => createMenuOpen.set(menuOpen)}
                                trigger={
                                  <Button
                                    emphasis="subtle"
                                    surface="canvas"
                                    accessibilityLabel={tr('New conversation in {name}', {
                                      name: group().name,
                                    })}
                                    tooltip={
                                      <Tooltip
                                        content={tr('New conversation in {name}', {
                                          name: group().name,
                                        })}
                                      />
                                    }
                                    disabled={props.switching()}
                                    style={{
                                      ...sidebarActionStyle(),
                                      opacity: showCreateAction() ? 1 : 0,
                                      transitionProperty: 'opacity',
                                      transitionDuration: reduceMotion() ? 0 : 120,
                                      transitionTimingFunction: 'ease-out',
                                    }}
                                    focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                    disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                                  >
                                    <Icon name="squarePen" size={14} color={canvasText().muted} />
                                  </Button>
                                }
                              >
                                <Each
                                  of={connectedCheckouts()}
                                  key={(item) => `${item.rootId}:${item.path}`}
                                >
                                  {(checkout) => {
                                    const root = () =>
                                      props.fleet
                                        ?.roots()
                                        .find((r) => r.rootId === checkout().rootId);
                                    const label = () => {
                                      const base =
                                        root()?.kind === 'local'
                                          ? tr('This computer')
                                          : (root()?.name ?? checkout().rootId);
                                      const sameRootCount = connectedCheckouts().filter(
                                        (c) => c.rootId === checkout().rootId,
                                      ).length;
                                      if (sameRootCount <= 1) return base;
                                      const segments = checkout()
                                        .path.split(/[\\/]/)
                                        .filter(Boolean);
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
                                          color={floatingText().secondary}
                                        />
                                        <Text
                                          style={{
                                            fontSize: FONT_SIZES.body,
                                            color: floatingText().text,
                                          }}
                                        >
                                          {label()}
                                        </Text>
                                      </MenuItem>
                                    );
                                  }}
                                </Each>
                              </Menu>
                            </If>
                          </View>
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
                        popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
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
                  };
                  return (
                    <View
                      style={
                        platform.idiom !== 'terminal' && key().startsWith('group:')
                          ? { backgroundColor: useResolvedTheme().surfaces.canvas.background }
                          : undefined
                      }
                    >
                      <If when={platform.idiom !== 'terminal' && key().startsWith('group:')}>
                        <View
                          style={{
                            position: 'absolute',
                            start: 0,
                            end: 0,
                            top: '100%',
                            height: 18,
                            backgroundImage: `linear-gradient(180deg, ${useResolvedTheme().surfaces.canvas.background}, ${useResolvedTheme().surfaces.canvas.background}00)`,
                            opacity: coveringGroup() === key() ? 1 : 0,
                            transitionProperty: 'opacity',
                            transitionDuration: reduceMotion() ? 0 : 120,
                            pointerEvents: 'none',
                          }}
                        />
                      </If>
                      <If when={rowKind() === 'gap'}>
                        <View style={{ height: sidebarGroupGap, pointerEvents: 'none' }} />
                      </If>
                      <If when={rowKind() === 'scope-add'}>
                        {(() => (
                          <View style={{ flexDirection: 'row', height: navigationRowHeight() }}>
                            <Button
                              emphasis="subtle"
                              surface="canvas"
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
                                minHeight: navigationRowHeight(),
                                height: navigationRowHeight(),
                                flexDirection: 'row',
                                alignItems: 'center',
                                justifyContent: 'flex-start',
                                gap: 8,
                                paddingHorizontal: 8,
                                paddingVertical: 0,
                                borderRadius: 0,
                              }}
                              focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                              disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                            >
                              <Icon name="plus" color={canvasText().accent} />
                              <Text style={{ color: canvasText().accent }}>
                                {addingProject() ? tr('Adding project…') : tr('Add project…')}
                              </Text>
                            </Button>
                          </View>
                        ))()}
                      </If>
                      <If when={rowKind() === 'scope-item'}>
                        {(() => {
                          const scope = () => scopesById().get(key());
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
                                emphasis="subtle"
                                surface="canvas"
                                disabled={!scope()}
                                onPress={() => {
                                  const current = scope();
                                  if (current) chooseScope(current.scope);
                                }}
                                style={{
                                  flex: 1,
                                  minWidth: 0,
                                  minHeight: compact() ? 32 : 44,
                                  paddingHorizontal: 8,
                                  paddingVertical: 0,
                                  flexDirection: 'column',
                                  alignItems: 'stretch',
                                  justifyContent: 'center',
                                  borderRadius: resolveThemeNominalRadius(
                                    useResolvedTheme(),
                                    CONTROL_RADIUS,
                                  ),
                                }}
                                focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                              >
                                <Text style={[{ color: canvasText().text }, { numberOfLines: 1 }]}>
                                  {scope()?.title}
                                </Text>
                                <Text style={[{ color: canvasText().muted }, { numberOfLines: 1 }]}>
                                  {scope()?.detail}
                                </Text>
                              </Button>
                              <If when={project()}>
                                <Button
                                  emphasis="subtle"
                                  surface="canvas"
                                  accessibilityLabel={tr('New conversation in {name}', {
                                    name: project()?.name ?? '',
                                  })}
                                  disabled={
                                    props.switching() || !project()?.available || !project()?.path
                                  }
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
                                  <Text style={{ color: canvasText().accent }}> + </Text>
                                </Button>
                              </If>
                            </View>
                          );
                        })()}
                      </If>
                      <If when={rowKind() === 'empty-projects'}>
                        {(() => (
                          <View
                            style={{
                              height: navigationRowHeight(),
                              justifyContent: 'center',
                              paddingHorizontal: 8,
                            }}
                          >
                            <Text
                              style={[
                                {
                                  ...resolveSecondaryTextStyle(useResolvedTheme()),
                                  color: useResolvedTheme().surfaces.canvas.foregrounds.muted,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {tr('No projects yet.')}
                            </Text>
                          </View>
                        ))()}
                      </If>
                      <If when={rowKind() === 'section-groups'}>
                        {(() => {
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
                                borderRadius: resolveThemeNominalRadius(
                                  useResolvedTheme(),
                                  CONTROL_RADIUS,
                                ),
                                ...groupDropStyle(unpinHovered()),
                              }}
                            >
                              <View style={{ flex: 1, minWidth: 0, paddingStart: 8 }}>
                                <Text
                                  role="header"
                                  style={[sidebarSectionHeaderStyle(), { numberOfLines: 1 }]}
                                >
                                  {tr('Groups')}
                                </Text>
                              </View>
                              <Button
                                emphasis="subtle"
                                surface="canvas"
                                accessibilityLabel={tr('New group')}
                                tooltip={<Tooltip content={tr('New group')} />}
                                disabled={!canCreateGroup() || groupBusy()}
                                onPress={() =>
                                  groupDialog.set({
                                    kind: 'create',
                                    targetRootId: createTargetRootId(),
                                  })
                                }
                                style={sidebarActionStyle()}
                                hoverStyle={{
                                  backgroundColor: useResolvedTheme().surfaces.canvas.states.quiet,
                                }}
                                activeStyle={{
                                  backgroundColor: useResolvedTheme().surfaces.canvas.states.press,
                                }}
                                focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                disabledStyle={resolveDisabledStyle(useResolvedTheme())}
                              >
                                <Icon name="plus" size={14} color={canvasText().muted} />
                              </Button>
                            </View>
                          );
                        })()}
                      </If>
                      <If when={rowKind() === 'empty-groups'}>
                        {(() => (
                          <View
                            style={{
                              height: navigationRowHeight(),
                              justifyContent: 'center',
                              paddingHorizontal: 8,
                            }}
                          >
                            <Text
                              style={[
                                {
                                  ...resolveSecondaryTextStyle(useResolvedTheme()),
                                  color: useResolvedTheme().surfaces.canvas.foregrounds.muted,
                                },
                                { numberOfLines: 1 },
                              ]}
                            >
                              {tr('No groups yet.')}
                            </Text>
                          </View>
                        ))()}
                      </If>
                      <If when={rowKind() === 'group-time'}>
                        <If when={currentGroup()} else={<View />}>
                          {(group) => {
                            const unpinHovered = () => isDropTargetHovered(`drop:${group().key}`);
                            return (
                              <View
                                ref={bindDropTarget(() => ({
                                  id: `drop:${group().key}`,
                                  data: { kind: 'unpin' },
                                  meta: { label: tr('Unpin'), priority: 10, clip: 'list' },
                                }))}
                                style={{
                                  height: navigationRowHeight(),
                                  justifyContent: 'center',
                                  paddingHorizontal: 8,
                                  borderRadius: resolveThemeNominalRadius(
                                    useResolvedTheme(),
                                    CONTROL_RADIUS,
                                  ),
                                  ...groupDropStyle(unpinHovered()),
                                }}
                              >
                                <Text
                                  role="header"
                                  style={[sidebarSectionHeaderStyle(), { numberOfLines: 1 }]}
                                >
                                  {group().name}
                                </Text>
                              </View>
                            );
                          }}
                        </If>
                      </If>
                      <If when={rowKind() === 'group-ungrouped'}>
                        <If when={currentGroup()} else={<View />}>
                          {(group) => {
                            const ungroupedDropHovered = () => hoveredUngrouped();
                            const open = () => !collapsed().has(group().key);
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
                                  borderRadius: resolveThemeNominalRadius(
                                    useResolvedTheme(),
                                    CONTROL_RADIUS,
                                  ),
                                  ...groupDropStyle(ungroupedDropHovered()),
                                }}
                              >
                                <Button
                                  emphasis="subtle"
                                  surface="canvas"
                                  accessibilityLabel={tr(
                                    open() ? 'Collapse {name}' : 'Expand {name}',
                                    {
                                      name: group().name,
                                    },
                                  )}
                                  expanded={open()}
                                  onPress={inputAction(toggleGroup, group().key)}
                                  style={{
                                    flex: 1,
                                    minWidth: 0,
                                    minHeight: navigationRowHeight(),
                                    height: navigationRowHeight(),
                                    flexDirection: 'row',
                                    alignItems: 'center',
                                    justifyContent: 'flex-start',
                                    gap: 6,
                                    paddingHorizontal: 8,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(
                                      useResolvedTheme(),
                                      CONTROL_RADIUS,
                                    ),
                                  }}
                                  focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                >
                                  <Text
                                    role="header"
                                    style={[
                                      sidebarSectionHeaderStyle(),
                                      { color: canvasText().muted, flexShrink: 1, minWidth: 0 },
                                      { numberOfLines: 1 },
                                    ]}
                                  >
                                    {group().name}
                                  </Text>
                                  <If when={!open()}>
                                    <Icon name="right" size={12} color={canvasText().muted} />
                                  </If>
                                  <If when={!open() ? foldedKind(group()) : null}>
                                    {(kind) => (
                                      <>
                                        <View style={{ flex: 1 }} />
                                        <SidebarStatusMark kind={kind} visible={browserVisible} />
                                      </>
                                    )}
                                  </If>
                                </Button>
                              </View>
                            );
                          }}
                        </If>
                      </If>
                      <If when={rowKind() === 'group-custom'}>
                        <If when={currentGroup()} else={<View />}>
                          {(group) => {
                            const customGroupKey = () => group().key;
                            const open = () => !collapsed().has(group().key);
                            const logicalUnreadTargets = () => {
                              const logical = group().logicalGroup;
                              const localCandidates = [
                                ...unreadSummary().sessions.filter(
                                  (session) => session.kind !== 'room',
                                ),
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
                            const canMarkRead = () =>
                              (Boolean(props.markSessionsRead) && groupUnread().length > 0) ||
                              (Boolean(props.fleet?.markReadTargets) &&
                                groupRemoteUnread().length > 0);
                            const customDropHovered = () =>
                              hoveredCustomGroupKey() === customGroupKey();
                            const currentLogicalGroup = (): LogicalSessionGroup | null =>
                              group().logicalGroup ?? null;
                            const hasOnlineBacking = () => {
                              const logical = currentLogicalGroup();
                              if (!logical) return false;
                              return logical.backing.some((entry) =>
                                isGroupTargetRootOnline(entry.rootId),
                              );
                            };
                            const row = (
                              <View
                                ref={bindDropTarget(() => ({
                                  id: `drop:custom:${customGroupKey()}`,
                                  data: { kind: 'group', groupKey: customGroupKey() },
                                  meta: { label: group().name, priority: 20, clip: 'list' },
                                }))}
                                style={{
                                  flexDirection: 'row',
                                  alignItems: 'center',
                                  height: navigationRowHeight(),
                                  borderRadius: resolveThemeNominalRadius(
                                    useResolvedTheme(),
                                    CONTROL_RADIUS,
                                  ),
                                  ...groupDropStyle(customDropHovered()),
                                }}
                              >
                                <Button
                                  emphasis="subtle"
                                  surface="canvas"
                                  accessibilityLabel={tr(
                                    open() ? 'Collapse {name}' : 'Expand {name}',
                                    {
                                      name: group().name,
                                    },
                                  )}
                                  expanded={open()}
                                  onPress={inputAction(toggleGroup, group().key)}
                                  style={{
                                    flex: 1,
                                    minWidth: 0,
                                    minHeight: navigationRowHeight(),
                                    height: navigationRowHeight(),
                                    flexDirection: 'row',
                                    alignItems: 'center',
                                    justifyContent: 'flex-start',
                                    gap: 8,
                                    paddingHorizontal: 8,
                                    paddingVertical: 0,
                                    borderRadius: resolveThemeNominalRadius(
                                      useResolvedTheme(),
                                      CONTROL_RADIUS,
                                    ),
                                  }}
                                  focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                >
                                  <GroupFolder open={open()} />
                                  <Text
                                    style={[
                                      {
                                        ...resolveSidebarLabelStyle(useResolvedTheme()),
                                        fontWeight: FONT_WEIGHTS.medium,
                                        color: canvasText().text,
                                        flex: 1,
                                        minWidth: 0,
                                      },
                                      { numberOfLines: 1 },
                                    ]}
                                  >
                                    {group().name}
                                  </Text>
                                  <If when={!open() ? foldedKind(group()) : null}>
                                    {(kind) => (
                                      <SidebarStatusMark kind={kind} visible={browserVisible} />
                                    )}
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
                                popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
                                trigger={row}
                              >
                                <SessionGroupMenuItems
                                  name={group().name}
                                  canMarkRead={canMarkRead()}
                                  markReadDisabled={
                                    isMarkingRead() ||
                                    (groupUnread().length > 0 && props.connectionLost())
                                  }
                                  renameDisabled={!hasOnlineBacking()}
                                  deleteDisabled={!hasOnlineBacking()}
                                  onMarkRead={() => {
                                    const localTargets = groupUnread();
                                    const remoteTargets = groupRemoteUnread();
                                    if (localTargets.length > 0)
                                      props.markSessionsRead?.(localTargets);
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
                          }}
                        </If>
                      </If>
                      <If when={rowKind() === 'group-pinned'}>
                        <RegularGroupRow pinned={true} />
                      </If>
                      <If when={rowKind() === 'group-project'}>
                        <RegularGroupRow pinned={false} />
                      </If>
                      <If when={rowKind() === 'session'}>
                        {(() => {
                          const entry = () => entriesByKey().get(key());
                          const localSession = () => sessionsById().get(key());
                          const session = () => entry()?.session ?? localSession();
                          const isRemote = () => Boolean(entry() && !entry()!.isLocal);
                          const isMirrored = () => Boolean(entry()?.mirrored);
                          const canActRemote = () =>
                            isRemote() &&
                            !isMirrored() &&
                            isFleetRootConnected(entry()!.ref.rootId);
                          const showActions = (target: {
                            session: SessionActionTarget;
                            origin: string | null;
                            action: SessionMenuAction;
                          }) => {
                            if (target.session.id === key()) openActions(target);
                          };
                          // On the desktop the More button sits inside the row and shows on
                          // the selected row without a status, while the pointer is on the row,
                          // while keyboard focus is inside the row, or while its menu is open.
                          const hovered = signal(false);
                          const focusedWithin = signal(false);
                          const menuOpen = signal(false);
                          effect(() => {
                            key();
                            hovered.set(false);
                            focusedWithin.set(false);
                            menuOpen.set(false);
                          });
                          const remoteGroupId = () => {
                            const remoteEntry = entry();
                            if (!remoteEntry || remoteEntry.isLocal) return null;
                            return (
                              remoteEntry.session.groupId ??
                              (props.fleet?.localRootId === null &&
                              remoteEntry.ref.rootId === props.fleet.activeRootId()
                                ? (sessionsById().get(remoteEntry.session.id)?.groupId ?? null)
                                : null)
                            );
                          };
                          const canMarkRowRead = () => {
                            if (isRemote()) {
                              const remoteEntry = entry();
                              return Boolean(
                                remoteEntry &&
                                  props.fleet?.markReadTargets &&
                                  canActRemote() &&
                                  remoteEntry.session.hasUnread &&
                                  !remoteEntry.session.archived &&
                                  remoteEntry.session.tailMessageId,
                              );
                            }
                            const current = localSession();
                            return Boolean(
                              current &&
                                props.markSessionsRead &&
                                current.hasUnread &&
                                !current.archived &&
                                current.tailMessageId,
                            );
                          };
                          const markRowRead = () => {
                            if (isRemote()) {
                              const remoteEntry = entry();
                              if (!remoteEntry) return;
                              void props.fleet?.markReadTargets?.([
                                {
                                  kind: 'session',
                                  rootId: remoteEntry.ref.rootId,
                                  sessionId: remoteEntry.ref.sessionId,
                                },
                              ]);
                              return;
                            }
                            const current = localSession();
                            if (current) props.markSessionsRead?.([current]);
                          };
                          const canMoveRowToGroup = () => {
                            if (isRemote()) {
                              const remoteEntry = entry();
                              return Boolean(
                                remoteEntry &&
                                  platform.idiom !== 'terminal' &&
                                  canActRemote() &&
                                  remoteEntry.session.kind === 'agent' &&
                                  !remoteEntry.session.archived &&
                                  !nestedRows().has(key()),
                              );
                            }
                            const current = localSession();
                            return Boolean(
                              current &&
                                platform.idiom !== 'terminal' &&
                                !current.archived &&
                                !nestedRows().has(key()),
                            );
                          };
                          const moveRowToGroup = () => {
                            if (isRemote()) {
                              const remoteEntry = entry();
                              if (!remoteEntry) return;
                              groupDialog.set({
                                kind: 'move',
                                targetRootId: remoteEntry.ref.rootId,
                                sessionId: remoteEntry.ref.sessionId,
                                currentGroupId: remoteGroupId(),
                              });
                              return;
                            }
                            const current = localSession();
                            if (!current) return;
                            groupDialog.set({
                              kind: 'move',
                              targetRootId: entry()?.ref.rootId ?? props.fleet?.localRootId ?? null,
                              sessionId: current.id,
                              currentGroupId: current.groupId ?? null,
                            });
                          };
                          const canRemoveRowFromGroup = () => {
                            if (isRemote()) return canMoveRowToGroup() && Boolean(remoteGroupId());
                            const current = localSession();
                            return Boolean(current && canMoveRowToGroup() && current.groupId);
                          };
                          const removeRowFromGroup = () => {
                            const currentEntry = entry();
                            if (currentEntry)
                              runEntryGroupAssignment(currentEntry, null, null, false);
                          };
                          const managed = () => {
                            const ref = entry()?.ref;
                            return ref && work?.managed(ref);
                          };
                          const handToBaka = () => {
                            const row = entry();
                            if (!row || row.session.kind !== 'agent' || row.session.archived)
                              return undefined;
                            const { sessionId, rootId } = row.ref;
                            if (!work?.canManageTasks() || !work.online(rootId) || row.mirrored)
                              return undefined;
                            if (managed()) {
                              const item = work.itemFor(row.ref);
                              if (!item || !canHandOff(item, work.online)) return undefined;
                              const direct = item.mode === 'direct';
                              return {
                                label: handoffLabel(work, item),
                                select: () => work.setMode(item, direct ? 'delegated' : 'direct'),
                              };
                            }
                            const bakaId = row.isLocal
                              ? props.bakaSession?.()
                              : props.fleet?.catalog.bakaStates().get(rootId)?.sessionId;
                            if (sessionId === bakaId) return undefined;
                            return {
                              label: tr('Hand to {name}', { name: bakaName() }),
                              select: () => work.adopt(row.ref),
                            };
                          };
                          const selectMenuAction = (action: SessionMenuAction) => {
                            if (isRemote()) {
                              const remoteEntry = entry();
                              if (remoteEntry) openRemoteSessionAction(remoteEntry, action);
                              return;
                            }
                            const current = localSession();
                            if (!current) return;
                            showActions({
                              session: sessionActionTarget(current),
                              origin: props.selected(),
                              action,
                            });
                          };
                          // Keep <SessionMenuItems> mounted across catalog updates so open
                          // Menu / ContextMenu items never lose their NodeIds mid-click.
                          const menuItems = () => (
                            <SessionMenuItems
                              session={(() => {
                                const current = session();
                                return current ? sessionActionTarget(current) : undefined;
                              })()}
                              childrenAvailable={!isRemote()}
                              besideAvailable={
                                !isRemote() &&
                                Boolean(
                                  props.canOpenBeside?.() &&
                                    key() !== props.selected() &&
                                    !props.beside?.().includes(key()),
                                )
                              }
                              handoff={handToBaka()}
                              onMarkRead={canMarkRowRead() ? markRowRead : undefined}
                              markReadDisabled={
                                isRemote()
                                  ? isMarkingRead()
                                  : props.connectionLost() || isMarkingRead()
                              }
                              onMoveToGroup={canMoveRowToGroup() ? moveRowToGroup : undefined}
                              onRemoveFromGroup={
                                canRemoveRowFromGroup() ? removeRowFromGroup : undefined
                              }
                              groupActionDisabled={
                                isRemote() ? groupBusy() : props.connectionLost() || groupBusy()
                              }
                              select={selectMenuAction}
                            />
                          );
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
                          const isBubble = () =>
                            platform.idiom !== 'terminal' && nestedRows().has(key());
                          const nested = () =>
                            platform.idiom !== 'terminal' && nestedRows().has(key());
                          const enclosingGroup = () => sessionGroupById().get(key());
                          const inProjectsGroup = () =>
                            showProjectsSection() && !pinnedRows().has(key());
                          const subtitleTokens = () => {
                            const current = session();
                            if (!current || isBubble() || platform.idiom === 'terminal') return [];
                            const parentLabel =
                              current.homeRoomTitle || (current.pinned ? creatorTitle() : '');
                            const pinnedFrom = parentLabel
                              ? tr('From {title}', { title: parentLabel })
                              : '';
                            return buildSessionSubtitle({
                              root: entry()?.root ?? null,
                              hasMultipleComputers: hasMultipleComputers(),
                              hasLocalRoot: hasLocalRoot(),
                              inProject: inProjectsGroup(),
                              projectHeaderShowsComputer: Boolean(
                                inProjectsGroup() && enclosingGroup()?.headerComputer,
                              ),
                              projectLabel:
                                entry()?.projectLabel || localWorkspaceLabel(current.workspace),
                              pinnedFromLabel: pinnedFrom || undefined,
                              mirrored: isMirrored(),
                            });
                          };
                          const isTwoLine = () =>
                            platform.idiom !== 'terminal' &&
                            !isBubble() &&
                            subtitleTokens().length > 0;
                          const itemHeight = () =>
                            isTwoLine() ? (compact() ? 46 : 52) : rowHeight();
                          const canOpenMenu = () =>
                            isRemote() ? canActRemote() : Boolean(session());
                          const actionsShown = () =>
                            canOpenMenu() &&
                            (platform.idiom === 'terminal' ||
                              hovered() ||
                              focusedWithin() ||
                              menuOpen() ||
                              (highlightedId() === key() && kind() === null) ||
                              actions()?.session.id === key() ||
                              (isRemote() &&
                                remoteActions()?.ref.rootId === entry()?.ref.rootId &&
                                remoteActions()?.session.id === entry()?.ref.sessionId));
                          const current = () => highlightedId() === key();
                          const kind = () => sessionKind(key());
                          const needsReading = () => kind() === 'blocked' || kind() === 'unread';
                          const quiet = () => {
                            const updated = session()?.updatedAt;
                            return (
                              kind() === null &&
                              updated !== undefined &&
                              Date.now() - updated > QUIET_AFTER_MS
                            );
                          };
                          const branch = () => {
                            const current = session();
                            return current ? branchCaption(current) : '';
                          };
                          const details = () => {
                            const current = session();
                            if (!current) return undefined;
                            const parentLabel = creatorTitle();
                            const ref = entry()?.ref;
                            const workItem = ref?.kind === 'agent' ? work?.itemFor(ref) : undefined;
                            const about = isMirrored()
                              ? tr('Offline mirror · Read only')
                              : workItem?.mode === 'direct'
                                ? tr('Manual')
                                : workItem?.mode === 'delegated'
                                  ? tr('Managed by {name}', { name: bakaName() })
                                  : parentLabel
                                    ? tr('From {title}', { title: parentLabel })
                                    : branch();
                            const when = formatSidebarRelativeTime(
                              current.updatedAt,
                              Date.now(),
                              tr('now'),
                            );
                            return [
                              current.title || tr('Untitled conversation'),
                              [about, when].filter(Boolean).join(' · '),
                            ]
                              .filter(Boolean)
                              .join('\n');
                          };
                          const row = (
                            <View
                              ref={bindDropTarget(() =>
                                isRemote() && !canActRemote()
                                  ? null
                                  : {
                                      id: `drop:row:${key()}`,
                                      data: { kind: 'row', sessionId: key() },
                                      meta: { priority: 15, clip: 'list' },
                                    },
                              )}
                              style={{
                                flexDirection: 'row',
                                height: itemHeight(),
                                paddingVertical: isTwoLine() && !compact() ? 2 : 0,
                                // Under the conversation that created it.
                                paddingStart: nested() ? nestInset : 0,
                              }}
                            >
                              <View
                                onMouseEnter={() => hovered.set(true)}
                                onMouseLeave={() => hovered.set(false)}
                                onFocusIn={() => focusedWithin.set(true)}
                                onFocusOut={() => focusedWithin.set(false)}
                                style={{
                                  flex: 1,
                                  minWidth: 0,
                                  flexDirection: 'row',
                                  borderRadius: resolveThemeNominalRadius(
                                    useResolvedTheme(),
                                    CONTROL_RADIUS,
                                  ),
                                  ...(useResolvedTheme().terminal
                                    ? {}
                                    : current()
                                      ? resolveSidebarSelectedRowStyle(useResolvedTheme())
                                      : {
                                          backgroundColor:
                                            !roomActive() && props.beside?.().includes(key())
                                              ? useResolvedTheme().surfaces.canvas.states.selected
                                              : hovered()
                                                ? useResolvedTheme().surfaces.canvas.states.quiet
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
                                              title:
                                                session()?.title || tr('Untitled conversation'),
                                              computer: entry()!.root!.name,
                                            })
                                          : tr('Open conversation {title}', {
                                              title:
                                                session()?.title || tr('Untitled conversation'),
                                            });
                                      if (kind() === 'blocked')
                                        return `${base} · ${sessionStatusCaption.waiting}`;
                                      if (kind() === 'working')
                                        return `${base} · ${sessionStatusCaption.working}`;
                                      return base;
                                    })()}
                                    disabled={!session()}
                                    selected={highlightedId() === key()}
                                    accessibilityState={{
                                      current: highlightedId() === key() ? 'page' : undefined,
                                    }}
                                    tooltip={
                                      useResolvedTheme().terminal ? undefined : (
                                        <Tooltip content={details()} placement="right" />
                                      )
                                    }
                                    onMouseEnter={() => {
                                      if (!isRemote()) schedulePrefetch(key());
                                    }}
                                    onMouseLeave={cancelHoverPrefetch}
                                    onPressDown={() => {
                                      if (!isRemote()) prefetchNow(key());
                                    }}
                                    onPress={() => {
                                      if (
                                        isRemote() ||
                                        (props.fleet && session()?.homeRoomSessionId)
                                      ) {
                                        selectSequence += 1;
                                        invalidateRemoteActionIntent();
                                        props.fleet?.openSession(
                                          entry()!.ref,
                                          session()?.homeRoomSessionId,
                                        );
                                        return;
                                      }
                                      inputAction(select, {
                                        id: key(),
                                        origin: props.selected(),
                                      })();
                                    }}
                                    emphasis="subtle"
                                    surface={
                                      current() && sidebarSelectedColors().usesSheet
                                        ? 'sheet'
                                        : 'canvas'
                                    }
                                    style={{
                                      flex: 1,
                                      minWidth: 0,
                                      minHeight: 0,
                                      flexDirection: 'column',
                                      alignItems: 'stretch',
                                      paddingStart: 8,
                                      paddingEnd:
                                        !useResolvedTheme().terminal && actionsShown() ? 32 : 8,
                                      paddingVertical: isTwoLine() ? 4 : 0,
                                      justifyContent: 'center',
                                      gap: isTwoLine() ? 2 : 0,
                                      borderRadius: resolveThemeNominalRadius(
                                        useResolvedTheme(),
                                        CONTROL_RADIUS,
                                      ),
                                      opacity: sessionDrop.state()?.item.key === key() ? 0.35 : 1,
                                      backgroundColor: useResolvedTheme().terminal
                                        ? highlightedId() === key()
                                          ? useResolvedTheme().colors.line
                                          : useResolvedTheme().colors.surface
                                        : 'transparent',
                                    }}
                                    hoverStyle={
                                      useResolvedTheme().terminal
                                        ? { backgroundColor: useResolvedTheme().colors.line }
                                        : current()
                                          ? { backgroundColor: sidebarSelectedColors().hoverBg }
                                          : { backgroundColor: 'transparent' }
                                    }
                                    activeStyle={{
                                      backgroundColor: current()
                                        ? sidebarSelectedColors().pressBg
                                        : useResolvedTheme().surfaces.canvas.states.press,
                                    }}
                                    focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
                                  >
                                    <View
                                      style={[
                                        {
                                          flexDirection: 'row',
                                          alignItems: 'center',
                                          gap: SIDEBAR_MARK_GAP,
                                        },
                                        { pointerEvents: 'none' },
                                      ]}
                                    >
                                      <If when={!useResolvedTheme().terminal}>
                                        <View style={{ width: SIDEBAR_MARK_SLOT, flexShrink: 0 }} />
                                      </If>
                                      <Text
                                        style={[
                                          useResolvedTheme().terminal
                                            ? {
                                                color:
                                                  current() || session()?.hasUnread
                                                    ? current()
                                                      ? sidebarSelectedColors().accentColor
                                                      : canvasText().accent
                                                    : current()
                                                      ? sidebarSelectedColors().textColor
                                                      : canvasText().text,
                                                flex: 1,
                                              }
                                            : {
                                                ...resolveSidebarLabelStyle(useResolvedTheme()),
                                                color: current()
                                                  ? sidebarSelectedColors().textColor
                                                  : quiet() && !hovered() && !focusedWithin()
                                                    ? canvasText().secondary
                                                    : canvasText().text,
                                                fontWeight: needsReading()
                                                  ? FONT_WEIGHTS.semibold
                                                  : current()
                                                    ? FONT_WEIGHTS.medium
                                                    : FONT_WEIGHTS.regular,
                                                flex: 1,
                                                minWidth: 0,
                                              },
                                          { numberOfLines: 1 },
                                        ]}
                                      >
                                        {session()?.title || tr('Untitled conversation')}
                                      </Text>
                                      <If when={!useResolvedTheme().terminal && branch()}>
                                        <Icon
                                          name="fork"
                                          size={12}
                                          color={
                                            current()
                                              ? sidebarSelectedColors().mutedColor
                                              : canvasText().muted
                                          }
                                        />
                                      </If>
                                      <If
                                        when={
                                          !useResolvedTheme().terminal && !actionsShown()
                                            ? kind()
                                            : null
                                        }
                                      >
                                        {(shape) => (
                                          <SidebarStatusMark
                                            testID={`sidebar-session-status-${key()}`}
                                            kind={shape}
                                            selected={current}
                                            visible={browserVisible}
                                          />
                                        )}
                                      </If>
                                      <If
                                        when={useResolvedTheme().terminal && session()?.hasUnread}
                                      >
                                        <Icon
                                          name="unread"
                                          color={
                                            current()
                                              ? sidebarSelectedColors().accentColor
                                              : canvasText().accent
                                          }
                                        />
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
                                            paddingStart: nestInset,
                                          },
                                          { pointerEvents: 'none' },
                                        ]}
                                      >
                                        <Each
                                          of={subtitleTokens().map((token, idx) => ({
                                            token,
                                            idx,
                                          }))}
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
                                            const subColor = () =>
                                              current()
                                                ? sidebarSelectedColors().mutedColor
                                                : canvasText().muted;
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
                                                      ...resolveMenuDetailTextStyle(
                                                        useResolvedTheme(),
                                                      ),
                                                      color: subColor(),
                                                      flexShrink: 0,
                                                    }}
                                                  >
                                                    ·
                                                  </Text>
                                                </If>
                                                <If when={computerTok() !== null}>
                                                  <Icon
                                                    name={
                                                      computerTok()!.rootKind === 'wsl'
                                                        ? 'terminal'
                                                        : 'globe'
                                                    }
                                                    size={11}
                                                    color={subColor()}
                                                  />
                                                </If>
                                                <Text
                                                  style={[
                                                    {
                                                      ...resolveMenuDetailTextStyle(
                                                        useResolvedTheme(),
                                                      ),
                                                      color: subColor(),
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
                                    <If when={useResolvedTheme().terminal}>
                                      <Text
                                        style={[
                                          {
                                            color: current()
                                              ? sidebarSelectedColors().mutedColor
                                              : canvasText().muted,
                                            ...resolveMenuDetailTextStyle(useResolvedTheme()),
                                          },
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
                                        {session()?.homeRoomTitle
                                          ? tr('From {title}', { title: session()!.homeRoomTitle! })
                                          : session()?.workspace.path
                                            ? pathBasename(session()!.workspace.path)
                                            : undefined}
                                      </Text>
                                    </If>
                                  </Button>
                                </View>
                                <If when={canOpenMenu()}>
                                  <Menu
                                    offset={4}
                                    margin={8}
                                    align="end"
                                    popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
                                    onOpenChange={({ open }) => menuOpen.set(open)}
                                    trigger={
                                      <Button
                                        emphasis="subtle"
                                        surface={
                                          current() && sidebarSelectedColors().usesSheet
                                            ? 'sheet'
                                            : 'canvas'
                                        }
                                        accessibilityLabel={tr('Actions for {title}', {
                                          title: session()?.title || tr('Untitled conversation'),
                                        })}
                                        disabled={!session()}
                                        style={[
                                          {
                                            ...(useResolvedTheme().terminal
                                              ? {
                                                  width: 32,
                                                  alignSelf: isTwoLine() ? 'flex-start' : 'stretch',
                                                  minHeight: isTwoLine() ? 28 : 0,
                                                  height: isTwoLine() ? 28 : undefined,
                                                }
                                              : {
                                                  position: 'absolute',
                                                  end: 0,
                                                  top: 0,
                                                  width: 32,
                                                  minHeight: isTwoLine() ? 28 : 0,
                                                  ...(isTwoLine() ? { height: 28 } : { bottom: 0 }),
                                                }),
                                            paddingHorizontal: 0,
                                            paddingVertical: 0,
                                            alignItems: 'center',
                                            justifyContent: 'center',
                                            borderRadius: resolveThemeNominalRadius(
                                              useResolvedTheme(),
                                              CONTROL_RADIUS,
                                            ),
                                            backgroundColor: menuOpen()
                                              ? current()
                                                ? sidebarSelectedColors().hoverBg
                                                : useResolvedTheme().surfaces.canvas.states.hover
                                              : 'transparent',
                                            opacity: actionsShown() ? 1 : 0,
                                          },
                                          { pointerEvents: actionsShown() ? 'auto' : 'none' },
                                        ]}
                                        hoverStyle={{
                                          backgroundColor: current()
                                            ? sidebarSelectedColors().hoverBg
                                            : useResolvedTheme().surfaces.canvas.states.hover,
                                        }}
                                        activeStyle={{
                                          backgroundColor: current()
                                            ? sidebarSelectedColors().pressBg
                                            : useResolvedTheme().surfaces.canvas.states.press,
                                        }}
                                        focusVisibleStyle={
                                          useResolvedTheme().terminal
                                            ? resolveControlFocusStyle(useResolvedTheme())
                                            : resolveFocusRingStyle(useResolvedTheme())
                                        }
                                      >
                                        <Icon
                                          name="more"
                                          size={14}
                                          color={
                                            current()
                                              ? sidebarSelectedColors().mutedColor
                                              : canvasText().muted
                                          }
                                        />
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
                                    ...resolveSecondaryTextStyle(useResolvedTheme()),
                                    color: useResolvedTheme().surfaces.canvas.foregrounds.muted,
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
                                popupStyle={resolveFloatingSurfaceStyle(useResolvedTheme())}
                                onOpenChange={({ open }) => menuOpen.set(open)}
                                trigger={row}
                              >
                                {menuItems()}
                              </ContextMenu>
                            </View>
                          );
                        })()}
                      </If>
                    </View>
                  );
                }}
              </List>
            </If>
          </View>
        </View>
        <WhatsNewSidebarCard
          eligible={() => props.docked() && !props.pinSidebar && (props.visible?.() ?? true)}
          availableHeight={listDockHeight}
          availableWidth={listDockWidth}
          sectionLayout={() => (platform.idiom === 'terminal' ? null : sidebarSectionLayout())}
        />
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
    </>
  );
  return (
    <View
      ref={(node) => {
        props.attach(node);
      }}
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={leaveSidebar}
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
        backgroundColor: useResolvedTheme().surfaces.canvas.background,
        padding: sidebarPadding,
        paddingTop: sidebarTopInset(),
        paddingBottom: platform.idiom === 'terminal' ? sidebarPadding : PANEL_INSET,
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
            style={{
              color: useResolvedTheme().surfaces.canvas.foregrounds.text,
              ...bodyTextStyle(),
              fontWeight: FONT_WEIGHTS.medium,
              flex: 1,
            }}
          >
            Maka
          </Text>
        </View>
      </If>
      <If when={platform.idiom !== 'terminal'}>
        <View
          desktop={windowDrag}
          style={{
            height: windowTitleBarHeight(),
            flexShrink: 0,
            flexDirection: 'row',
            alignItems: 'center',
            justifyContent: 'flex-end',
            gap: sidebarActionGap,
          }}
        >
          <If when={canMarkAllRead()}>
            <Button
              emphasis="subtle"
              surface="canvas"
              accessibilityLabel={tr('Mark all as read')}
              tooltip={<Tooltip content={tr('Mark all as read')} placement="bottom" />}
              disabled={
                isMarkingRead() ||
                ((multiComputerUnread()?.includeLocal ?? true) && props.connectionLost())
              }
              onPress={handleMarkAllRead}
              style={{
                ...sidebarTitleButtonStyle(),
                minHeight: sidebarTitleButtonStyle().height,
                paddingHorizontal: 0,
                paddingVertical: 0,
              }}
              focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
              disabledStyle={resolveDisabledStyle(useResolvedTheme())}
            >
              <If
                when={isMarkingRead()}
                else={<Icon name="doneAll" size={14} color={canvasText().muted} />}
              >
                <LoadingIndicator size={12} label={tr('Mark all as read')} />
              </If>
            </Button>
          </If>
          <If when={showComputerFilter()}>
            <ComputerFilterPopover fleet={props.fleet!} />
          </If>
          <Button
            emphasis="subtle"
            surface="canvas"
            accessibilityLabel={tr('Search conversations')}
            ref={attachNavigation}
            tooltip={
              <Tooltip content={`${tr('Search')} · ${keymap.label('mod+k')}`} placement="bottom" />
            }
            onPress={inputAction(props.search, props.selected())}
            style={{
              ...sidebarTitleButtonStyle(),
              minHeight: sidebarTitleButtonStyle().height,
              paddingHorizontal: 0,
              paddingVertical: 0,
            }}
            focusVisibleStyle={resolveFocusRingStyle(useResolvedTheme())}
          >
            <Icon name="search" size={14} color={canvasText().muted} />
          </Button>
        </View>
      </If>
      {conversations()}
      <View
        style={{
          flexDirection: 'row',
          alignItems: 'center',
          gap: 4,
          ...(useResolvedTheme().terminal
            ? { paddingTop: 8, borderTopWidth: 1, borderTopColor: useResolvedTheme().colors.line }
            : {}),
        }}
      >
        <If when={Boolean(work || props.openAutomations || props.fleet?.openAutomationsOn)}>
          <Button
            emphasis="subtle"
            surface={
              automationsSelected() && sidebarSelectedColors().usesSheet ? 'sheet' : 'canvas'
            }
            accessibilityLabel={tr('Automations')}
            tooltip={<Tooltip content={tr('Automations')} />}
            selected={automationsSelected()}
            accessibilityState={{ current: automationsSelected() ? 'page' : undefined }}
            disabled={props.connectionLost()}
            onPress={openAutomationsNav}
            style={{
              flex: 1,
              minWidth: 0,
              minHeight: navigationRowHeight(),
              height: navigationRowHeight(),
              flexDirection: 'row',
              justifyContent: 'flex-start',
              gap: 8,
              paddingHorizontal: 8,
              paddingVertical: 0,
              alignItems: 'center',
              borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
              ...(automationsSelected() ? resolveSidebarSelectedRowStyle(useResolvedTheme()) : {}),
            }}
            hoverStyle={
              automationsSelected()
                ? { backgroundColor: sidebarSelectedColors().hoverBg }
                : { backgroundColor: useResolvedTheme().surfaces.canvas.states.hover }
            }
            activeStyle={
              automationsSelected()
                ? { backgroundColor: sidebarSelectedColors().pressBg }
                : { backgroundColor: useResolvedTheme().surfaces.canvas.states.press }
            }
            focusVisibleStyle={
              useResolvedTheme().terminal
                ? { backgroundColor: useResolvedTheme().colors.pressed }
                : resolveFocusRingStyle(useResolvedTheme())
            }
            disabledStyle={resolveDisabledStyle(useResolvedTheme())}
          >
            <Icon
              name="activity"
              size={sidebarIconSize()}
              color={
                automationsSelected() ? sidebarSelectedColors().textColor : canvasText().secondary
              }
              filled={automationsSelected()}
            />
            <Text
              style={{
                ...resolveSidebarLabelStyle(useResolvedTheme()),
                ...singleLineText,
                color: automationsSelected() ? sidebarSelectedColors().textColor : navText(),
                flexShrink: 1,
              }}
            >
              {tr('Automations')}
            </Text>
          </Button>
        </If>
        <Button
          emphasis="subtle"
          surface="canvas"
          accessibilityLabel={tr('Open settings')}
          tooltip={
            <Tooltip
              content={
                ownTitleBar ? `${tr('Settings')} · ${keymap.label('mod+,')}` : tr('Settings')
              }
            />
          }
          onPress={inputAction(props.settings, props.selected())}
          style={{
            flexShrink: 1,
            minWidth: 0,
            minHeight: navigationRowHeight(),
            height: navigationRowHeight(),
            flexDirection: 'row',
            justifyContent: 'flex-start',
            gap: 8,
            paddingHorizontal: 8,
            paddingVertical: 0,
            alignItems: 'center',
            borderRadius: resolveThemeNominalRadius(useResolvedTheme(), CONTROL_RADIUS),
          }}
          focusVisibleStyle={
            useResolvedTheme().terminal
              ? { backgroundColor: useResolvedTheme().colors.pressed }
              : resolveFocusRingStyle(useResolvedTheme())
          }
        >
          <Icon name="settings" size={sidebarIconSize()} color={canvasText().secondary} />
          <Text
            style={{
              ...resolveSidebarLabelStyle(useResolvedTheme()),
              ...singleLineText,
              color: canvasText().secondary,
              flexShrink: 1,
            }}
          >
            {tr('Settings')}
          </Text>
        </Button>
        <SidebarUpdateButton />
      </View>
    </View>
  );
}
