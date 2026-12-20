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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import type { BrowserProject } from './browsing';
import type { ConversationGroup } from './conversationGroups';
import type {
  CatalogSession,
  LogicalProjectGroup,
  ProjectCheckout,
  RootInfo,
  ScopedCatalogRow,
  ScopedSessionRef,
} from './scopedRoots';
function checkoutPath(session: {
  workspace: { path: string; worktree?: { directory: string } | null };
}): string {
  return session.workspace.worktree?.directory ?? session.workspace.path;
}
import { pathBasename } from './pathUtils.ts';
import type { SidebarSortMode } from './sidebarPreferences';
import { isBotFamilySession, type UnreadSummary } from './unread.ts';

const REMOTE_KEY_PREFIX = 'remote:';

export function remoteRowKey(ref: Pick<ScopedSessionRef, 'rootId' | 'sessionId'>): string {
  return `${REMOTE_KEY_PREFIX}${ref.rootId}:${ref.sessionId}`;
}

export function isRemoteRowKey(key: string): boolean {
  return key.startsWith(REMOTE_KEY_PREFIX);
}

export type SessionSubtitleToken =
  | { kind: 'waiting'; text: string }
  | {
      kind: 'computer';
      name: string;
      rootKind: RootInfo['kind'];
      offline: boolean;
    }
  | { kind: 'text'; text: string };

export type SessionSubtitleInput = {
  /** Null when single-computer or root metadata is absent. */
  root: Pick<RootInfo, 'name' | 'kind' | 'connected' | 'mirrored'> | null;
  hasMultipleComputers: boolean;
  hasLocalRoot: boolean;
  /** True when the row sits under a project header (Projects sort mode, unpinned). */
  inProject: boolean;
  /** True when the enclosing project header already uniquely names one computer. */
  projectHeaderShowsComputer: boolean;
  waitingLabel?: string;
  projectLabel?: string;
  branchLabel?: string;
  pinnedFromLabel?: string;
  mirrored?: boolean;
};

/**
 * Computes the quiet 2nd-line metadata tokens for a conversation row.
 * Returns an empty array when nothing non-redundant needs to be said so the
 * row collapses cleanly back to a compact single line.
 *
 * Local computer stays unmarked ("local is the quiet default"); non-local
 * computers (WSL / remote) are labeled unless the enclosing single-computer
 * project header already expresses the computer.
 */
export function buildSessionSubtitle(input: SessionSubtitleInput): SessionSubtitleToken[] {
  const tokens: SessionSubtitleToken[] = [];
  if (input.waitingLabel) {
    tokens.push({ kind: 'waiting', text: input.waitingLabel });
  }
  const showComputer =
    input.root !== null &&
    input.hasMultipleComputers &&
    !input.projectHeaderShowsComputer &&
    (input.root.kind !== 'local' || !input.hasLocalRoot);
  if (showComputer && input.root) {
    tokens.push({
      kind: 'computer',
      name: input.root.name,
      rootKind: input.root.kind,
      offline: Boolean(input.mirrored || !input.root.connected),
    });
  }
  if (input.pinnedFromLabel) {
    tokens.push({ kind: 'text', text: input.pinnedFromLabel });
  } else if (!input.inProject && input.projectLabel) {
    tokens.push({ kind: 'text', text: input.projectLabel });
  }
  if (input.branchLabel) {
    tokens.push({ kind: 'text', text: input.branchLabel });
  }
  return tokens;
}

export type ProjectHeaderComputer = {
  rootId: string;
  name: string;
  rootKind: RootInfo['kind'];
  offline: boolean;
};

/**
 * Returns the computer badge to show once on a project header when that project
 * lives exclusively on a single non-local computer (so child rows do not repeat it).
 * Returns null for local-only projects (unmarked default) and for multi-computer
 * merged repos (where child rows differentiate their computer on line 2).
 */
export function projectHeaderComputer(
  checkouts: readonly ProjectCheckout[],
  roots: readonly RootInfo[],
  hasMultipleComputers: boolean,
  hasLocalRoot: boolean,
): ProjectHeaderComputer | null {
  if (!hasMultipleComputers) return null;
  const distinctRoots = [...new Set(checkouts.map((c) => c.rootId))];
  if (distinctRoots.length !== 1) return null;
  const root = roots.find((r) => r.rootId === distinctRoots[0]);
  if (!root) return null;
  if (root.kind === 'local' && hasLocalRoot) return null;
  return {
    rootId: root.rootId,
    name: root.name,
    rootKind: root.kind,
    offline: !root.connected,
  };
}

export type UnifiedSession = AgentSession | CatalogSession;

export type UnifiedSessionEntry = {
  key: string;
  ref: ScopedSessionRef;
  session: UnifiedSession;
  isLocal: boolean;
  mirrored: boolean;
  root: RootInfo | null;
  projectLabel: string;
};

export type UnifiedSidebarGroup = ConversationGroup<BrowserProject> & {
  name: string;
  /** All checkouts belonging to this logical project across computers. */
  checkouts: ProjectCheckout[];
  /** Non-null when this project lives solely on one non-local computer. */
  headerComputer: ProjectHeaderComputer | null;
  /** True when the group originates only from non-local computers (no local project backing). */
  remoteOnly: boolean;
};

export type MergeMultiComputerInput = {
  localRootId: string | null;
  activeRootId?: string | null;
  roots: readonly RootInfo[];
  localGroups: readonly (ConversationGroup<BrowserProject> & { name: string })[];
  localSessionsById: ReadonlyMap<string, AgentSession>;
  localWorkspaceLabel: (workspace: AgentSession['workspace']) => string;
  remoteRows: readonly ScopedCatalogRow[];
  remoteProjectGroups: readonly LogicalProjectGroup[];
  repoIdentity: (rootId: string, path: string) => string | null;
  computerFilter: string | null;
  sortMode: SidebarSortMode;
  filter: 'all' | 'needs_you' | 'archived';
};

export function mergeMultiComputerSidebar(input: MergeMultiComputerInput): {
  groups: UnifiedSidebarGroup[];
  entriesByKey: Map<string, UnifiedSessionEntry>;
} {
  const {
    localRootId,
    activeRootId = localRootId,
    roots,
    localGroups,
    localSessionsById,
    localWorkspaceLabel,
    remoteRows,
    remoteProjectGroups,
    repoIdentity,
    computerFilter,
    sortMode,
    filter,
  } = input;

  const rootById = new Map(roots.map((r) => [r.rootId, r] as const));
  const localRoot = localRootId ? (rootById.get(localRootId) ?? null) : null;
  const hasLocalRoot = roots.some((r) => r.kind === 'local');
  const hasMultipleComputers = roots.length > 1;
  const includeLocal =
    localRootId !== null && (computerFilter === null || computerFilter === localRootId);

  const entriesByKey = new Map<string, UnifiedSessionEntry>();

  if (includeLocal) {
    for (const [id, session] of localSessionsById) {
      entriesByKey.set(id, {
        key: id,
        ref: { rootId: localRootId, sessionId: id, kind: 'agent' },
        session,
        isLocal: true,
        mirrored: false,
        root: localRoot,
        projectLabel: localWorkspaceLabel(session.workspace),
      });
    }
  }

  // Non-local rows (on web where localRootId is null, every row comes from remoteRows).
  const filteredRemoteRows = remoteRows.filter((row) => {
    if (localRootId !== null && row.ref.rootId === localRootId) return false;
    if (computerFilter !== null && row.ref.rootId !== computerFilter) return false;
    if (filter === 'archived') return Boolean(row.session.archived);
    if (filter === 'needs_you') {
      return (
        !row.session.archived &&
        (row.session.activity === 'waiting' || Boolean(row.session.hasUnread))
      );
    }
    return !row.session.archived;
  });

  for (const row of filteredRemoteRows) {
    const key = remoteRowKey(row.ref);
    entriesByKey.set(key, {
      key,
      ref: row.ref,
      session: row.session,
      isLocal: false,
      mirrored: Boolean(row.mirrored),
      root: rootById.get(row.ref.rootId) ?? null,
      projectLabel: pathBasename(checkoutPath(row.session)),
    });
  }

  // Fast path: single-computer local only (or archived filter where remote mirrors don't apply).
  const hasRemoteEntries =
    filteredRemoteRows.length > 0 ||
    remoteProjectGroups.some((g) =>
      g.checkouts.some(
        (c) =>
          (localRootId === null || c.rootId !== localRootId) &&
          (computerFilter === null || c.rootId === computerFilter),
      ),
    );

  if (includeLocal && !hasRemoteEntries && computerFilter === null) {
    const groups: UnifiedSidebarGroup[] = localGroups.map((g) => ({
      ...g,
      checkouts:
        g.project?.path && localRootId
          ? [{ rootId: localRootId, path: g.project.path, projectId: g.project.reference.id }]
          : g.path && localRootId
            ? [{ rootId: localRootId, path: g.path, projectId: null }]
            : [],
      headerComputer: null,
      remoteOnly: false,
    }));
    return { groups, entriesByKey };
  }

  const sortKeysByUpdatedDesc = (keys: string[]) =>
    keys.sort((a, b) => {
      const sa = entriesByKey.get(a)?.session;
      const sb = entriesByKey.get(b)?.session;
      return (sb?.updatedAt ?? 0) - (sa?.updatedAt ?? 0);
    });

  const mergeKeepingNested = (
    orderedKeys: readonly string[],
    nested: ReadonlySet<string>,
    extraKeys: readonly string[],
  ): string[] => {
    const blocks: string[][] = [];
    for (const key of orderedKeys) {
      if (nested.has(key) && blocks.length > 0) {
        blocks[blocks.length - 1]!.push(key);
      } else {
        blocks.push([key]);
      }
    }
    for (const key of extraKeys) {
      blocks.push([key]);
    }
    blocks.sort((a, b) => {
      const sa = entriesByKey.get(a[0]!)?.session;
      const sb = entriesByKey.get(b[0]!)?.session;
      return (sb?.updatedAt ?? 0) - (sa?.updatedAt ?? 0);
    });
    return blocks.flat();
  };

  // Collect pinned keys across included computers (when filter === 'all').
  const remotePinnedKeys: string[] = [];
  if (filter === 'all') {
    for (const row of filteredRemoteRows) {
      if (row.session.pinned) remotePinnedKeys.push(remoteRowKey(row.ref));
    }
  }

  if (sortMode === 'time' || filter !== 'all') {
    const localPinned = includeLocal ? (localGroups.find((g) => g.pinned)?.sessions ?? []) : [];
    const pinnedSessions = sortKeysByUpdatedDesc([...localPinned, ...remotePinnedKeys]);

    const localRegularGroups = includeLocal ? localGroups.filter((g) => !g.pinned) : [];
    const localRegular = localRegularGroups.flatMap((g) => g.sessions);
    const localRegularNested = new Set(localRegularGroups.flatMap((g) => [...g.nested]));
    const remoteRegular = filteredRemoteRows
      .filter((row) => filter !== 'all' || !row.session.pinned)
      .map((row) => remoteRowKey(row.ref));
    const regularSessions = mergeKeepingNested(localRegular, localRegularNested, remoteRegular);

    const groups: UnifiedSidebarGroup[] = [];
    if (pinnedSessions.length > 0 && filter === 'all') {
      groups.push({
        key: 'pinned',
        name: 'Pinned',
        path: null,
        project: null,
        customGroup: null,
        pinned: true,
        nested: new Set(),
        sessions: pinnedSessions,
        checkouts: [],
        headerComputer: null,
        remoteOnly: false,
      });
    }
    if (regularSessions.length > 0) {
      groups.push({
        key: 'time:recent',
        name: 'Recent',
        path: null,
        project: null,
        customGroup: null,
        pinned: false,
        nested: localRegularNested,
        sessions: regularSessions,
        checkouts: [],
        headerComputer: null,
        remoteOnly: !includeLocal,
      });
    }
    return { groups, entriesByKey };
  }

  if (sortMode === 'group') {
    const groups: UnifiedSidebarGroup[] = [];
    const localPinned = includeLocal ? (localGroups.find((g) => g.pinned)?.sessions ?? []) : [];
    const pinnedSessions = sortKeysByUpdatedDesc([...localPinned, ...remotePinnedKeys]);
    if (pinnedSessions.length > 0) {
      groups.push({
        key: 'pinned',
        name: 'Pinned',
        path: null,
        project: null,
        customGroup: null,
        pinned: true,
        nested: new Set(),
        sessions: pinnedSessions,
        checkouts: [],
        headerComputer: null,
        remoteOnly: false,
      });
    }
    const groupedRemoteKeys = new Set<string>();
    if (includeLocal) {
      for (const g of localGroups) {
        if (g.pinned) continue;
        if (g.key === 'ungrouped') continue;
        groups.push({
          ...g,
          checkouts: [],
          headerComputer: null,
          remoteOnly: false,
        });
      }
    } else if (
      localRootId === null &&
      activeRootId &&
      (computerFilter === null || computerFilter === activeRootId)
    ) {
      // On Web there is no localRootId, so localGroups carries the active Host's custom groups.
      for (const g of localGroups) {
        if (g.pinned || g.key === 'ungrouped') continue;
        const mappedSessions: string[] = [];
        const mappedNested = new Set<string>();
        for (const id of g.sessions) {
          const rKey = remoteRowKey({ rootId: activeRootId, sessionId: id });
          if (!entriesByKey.has(rKey)) continue;
          mappedSessions.push(rKey);
          groupedRemoteKeys.add(rKey);
          if (g.nested.has(id)) mappedNested.add(rKey);
        }
        groups.push({
          ...g,
          sessions: mappedSessions,
          nested: mappedNested,
          checkouts: [],
          headerComputer: null,
          remoteOnly: false,
        });
      }
    }
    const localUngroupedGroup = includeLocal
      ? localGroups.find((g) => g.key === 'ungrouped')
      : undefined;
    const localUngrouped = localUngroupedGroup?.sessions ?? [];
    const localUngroupedNested = localUngroupedGroup?.nested ?? new Set<string>();
    const remoteRegular = filteredRemoteRows
      .filter((row) => !row.session.pinned)
      .map((row) => remoteRowKey(row.ref))
      .filter((key) => !groupedRemoteKeys.has(key));
    const ungroupedSessions = mergeKeepingNested(
      localUngrouped,
      localUngroupedNested,
      remoteRegular,
    );
    if (
      ungroupedSessions.length > 0 ||
      (includeLocal && localGroups.some((g) => g.key === 'ungrouped'))
    ) {
      groups.push({
        key: 'ungrouped',
        name: 'Ungrouped',
        path: null,
        project: null,
        customGroup: null,
        pinned: false,
        nested: new Set(localUngroupedNested),
        sessions: ungroupedSessions,
        checkouts: [],
        headerComputer: null,
        remoteOnly: !includeLocal,
      });
    }
    return { groups, entriesByKey };
  }

  // Projects sort mode: merge local projects and non-local projects by repoIdentity!
  const resultGroups: UnifiedSidebarGroup[] = [];
  const localPinned = includeLocal ? (localGroups.find((g) => g.pinned)?.sessions ?? []) : [];
  const pinnedSessions = sortKeysByUpdatedDesc([...localPinned, ...remotePinnedKeys]);
  if (pinnedSessions.length > 0) {
    resultGroups.push({
      key: 'pinned',
      name: 'Pinned',
      path: null,
      project: null,
      customGroup: null,
      pinned: true,
      nested: new Set(),
      sessions: pinnedSessions,
      checkouts: [],
      headerComputer: null,
      remoteOnly: false,
    });
  }

  const byRepoIdentity = new Map<string, UnifiedSidebarGroup>();
  const projectGroups: UnifiedSidebarGroup[] = [];

  if (includeLocal && localRootId) {
    for (const g of localGroups) {
      if (g.pinned) continue;
      const checkout: ProjectCheckout | null = g.project?.path
        ? { rootId: localRootId, path: g.project.path, projectId: g.project.reference.id }
        : g.path
          ? { rootId: localRootId, path: g.path, projectId: null }
          : null;
      const unified: UnifiedSidebarGroup = {
        ...g,
        sessions: [...g.sessions],
        checkouts: checkout ? [checkout] : [],
        headerComputer: null,
        remoteOnly: false,
      };
      projectGroups.push(unified);
      if (checkout) {
        const repo = repoIdentity(localRootId, checkout.path);
        if (repo && !byRepoIdentity.has(repo)) {
          byRepoIdentity.set(repo, unified);
        }
      }
    }
  }

  // Merge remote/WSL project groups into matching local repo groups or append as standalone project groups.
  for (const remoteGroup of remoteProjectGroups) {
    const remoteCheckouts = remoteGroup.checkouts.filter(
      (c) =>
        (localRootId === null || c.rootId !== localRootId) &&
        (computerFilter === null || c.rootId === computerFilter),
    );
    const remoteSessionKeys = remoteGroup.sessions
      .filter(
        (row) =>
          (localRootId === null || row.ref.rootId !== localRootId) &&
          (computerFilter === null || row.ref.rootId === computerFilter) &&
          !row.session.pinned &&
          !row.session.archived,
      )
      .map((row) => remoteRowKey(row.ref));

    if (remoteCheckouts.length === 0 && remoteSessionKeys.length === 0) continue;

    const repoKey = remoteGroup.key.startsWith('repo:')
      ? remoteGroup.key.slice('repo:'.length)
      : null;
    const existing = repoKey ? byRepoIdentity.get(repoKey) : undefined;
    if (existing) {
      for (const c of remoteCheckouts) {
        if (!existing.checkouts.some((e) => e.rootId === c.rootId && e.path === c.path)) {
          existing.checkouts.push(c);
        }
      }
      existing.sessions = mergeKeepingNested(existing.sessions, existing.nested, remoteSessionKeys);
    } else {
      const standalone: UnifiedSidebarGroup = {
        key: `remote-project:${remoteGroup.key}`,
        name: remoteGroup.name,
        path: remoteCheckouts[0]?.path ?? null,
        project: null,
        customGroup: null,
        pinned: false,
        nested: new Set(),
        sessions: sortKeysByUpdatedDesc(remoteSessionKeys),
        checkouts: [...remoteCheckouts],
        headerComputer: null,
        remoteOnly: true,
      };
      projectGroups.push(standalone);
      if (repoKey && !byRepoIdentity.has(repoKey)) {
        byRepoIdentity.set(repoKey, standalone);
      }
    }
  }

  // Finalize headerComputer tag on every project group.
  for (const g of projectGroups) {
    g.headerComputer = projectHeaderComputer(
      g.checkouts,
      roots,
      hasMultipleComputers,
      hasLocalRoot,
    );
  }

  // Sort remote-only projects by most recent activity while preserving local project order when local is present.
  if (!includeLocal) {
    projectGroups.sort((a, b) => {
      const ta = entriesByKey.get(a.sessions[0] ?? '')?.session.updatedAt ?? 0;
      const tb = entriesByKey.get(b.sessions[0] ?? '')?.session.updatedAt ?? 0;
      return tb - ta || a.name.localeCompare(b.name);
    });
  }

  resultGroups.push(...projectGroups);
  return { groups: resultGroups, entriesByKey };
}

export const MAX_SIDEBAR_BOT_WORKERS = 3;

export type RootBotSummary = {
  readonly sessionId: string | null;
  readonly unread: boolean;
  readonly unreadThrough?: number | null;
  readonly hasUnreadSessionRow?: boolean;
  readonly openChoiceCount?: number;
  readonly workers: readonly CatalogSession[];
};

export type FleetMarkReadTarget =
  | { readonly kind: 'session'; readonly rootId: string; readonly sessionId: string }
  | {
      readonly kind: 'bot';
      readonly rootId: string;
      readonly sessionId: string;
      readonly through: number;
      readonly markSessionRead: boolean;
    };

export type MultiComputerBotWorker = {
  readonly key: string;
  readonly rootId: string | null;
  readonly sessionId: string;
  readonly title: string;
  readonly activity: CatalogSession['activity'];
  readonly updatedAt: number;
  readonly computerLabel: string | null;
  readonly rootKind: RootInfo['kind'] | null;
};

const botWorkerActivityRank = (activity: CatalogSession['activity']): number =>
  activity === 'waiting' ? 0 : activity === 'working' ? 1 : 2;

/**
 * Collect active or currently selected Bot worker sessions across local and connected peer Roots.
 * Local workers stay unmarked; non-local workers carry their computer label.
 */
export function collectMultiComputerBotWorkers(input: {
  localRootId: string | null;
  roots: readonly RootInfo[];
  localWorkers: readonly CatalogSession[];
  botStates: ReadonlyMap<string, RootBotSummary>;
  selectedRef: ScopedSessionRef | null;
  localSelectedId: string | null;
  computerFilter: string | null;
  limit?: number;
}): { visible: MultiComputerBotWorker[]; overflowCount: number } {
  const {
    localRootId,
    roots,
    localWorkers,
    botStates,
    selectedRef,
    localSelectedId,
    computerFilter,
    limit = MAX_SIDEBAR_BOT_WORKERS,
  } = input;
  const hasLocalRoot = localRootId !== null;
  const includeLocal = hasLocalRoot && (computerFilter === null || computerFilter === localRootId);
  const all: MultiComputerBotWorker[] = [];

  if (includeLocal) {
    for (const session of localWorkers) {
      if (session.archived) continue;
      const isSelected =
        selectedRef !== null
          ? selectedRef.rootId === localRootId && selectedRef.sessionId === session.id
          : localSelectedId === session.id;
      if (session.activity === 'idle' && !isSelected) continue;
      all.push({
        key: session.id,
        rootId: localRootId,
        sessionId: session.id,
        title: session.title,
        activity: session.activity,
        updatedAt: session.updatedAt,
        computerLabel: null,
        rootKind: 'local',
      });
    }
  }

  for (const root of roots) {
    if (!root.connected) continue;
    if (localRootId !== null && root.rootId === localRootId) continue;
    if (computerFilter !== null && root.rootId !== computerFilter) continue;
    const bot = botStates.get(root.rootId);
    if (!bot) continue;
    for (const session of bot.workers) {
      if (session.archived) continue;
      const isSelected =
        selectedRef?.rootId === root.rootId && selectedRef.sessionId === session.id;
      if (session.activity === 'idle' && !isSelected) continue;
      all.push({
        key: remoteRowKey({ rootId: root.rootId, sessionId: session.id }),
        rootId: root.rootId,
        sessionId: session.id,
        title: session.title,
        activity: session.activity,
        updatedAt: session.updatedAt,
        computerLabel: root.kind === 'local' && hasLocalRoot ? null : root.name,
        rootKind: root.kind,
      });
    }
  }

  all.sort(
    (a, b) =>
      botWorkerActivityRank(a.activity) - botWorkerActivityRank(b.activity) ||
      b.updatedAt - a.updatedAt,
  );
  return {
    visible: all.slice(0, limit),
    overflowCount: Math.max(0, all.length - limit),
  };
}

export function isAnyBotSelected(input: {
  automationsActive: boolean;
  localRootId: string | null;
  localBotSessionId: string | null;
  localSelectedId: string | null;
  selectedRef: ScopedSessionRef | null;
  botStates: ReadonlyMap<string, RootBotSummary>;
}): boolean {
  if (input.automationsActive) return false;
  if (input.selectedRef) {
    const { rootId, sessionId } = input.selectedRef;
    if (input.localRootId !== null && rootId === input.localRootId) {
      return input.localBotSessionId !== null && sessionId === input.localBotSessionId;
    }
    const botId = input.botStates.get(rootId)?.sessionId ?? null;
    return botId !== null && sessionId === botId;
  }
  return input.localBotSessionId !== null && input.localSelectedId === input.localBotSessionId;
}

export function hasAnyBotUnread(input: {
  localRootId: string | null;
  localBotUnread: boolean;
  roots: readonly RootInfo[];
  botStates: ReadonlyMap<string, RootBotSummary>;
  computerFilter: string | null;
  excludeRootId?: string | null;
}): boolean {
  const {
    localRootId,
    localBotUnread,
    roots,
    botStates,
    computerFilter,
    excludeRootId = null,
  } = input;
  if (
    localRootId !== null &&
    localRootId !== excludeRootId &&
    (computerFilter === null || computerFilter === localRootId)
  ) {
    if (localBotUnread) return true;
  }
  for (const root of roots) {
    if (!root.connected) continue;
    if (localRootId !== null && root.rootId === localRootId) continue;
    if (excludeRootId !== null && root.rootId === excludeRootId) continue;
    if (computerFilter !== null && root.rootId !== computerFilter) continue;
    if (botStates.get(root.rootId)?.unread) return true;
  }
  return false;
}

export function countBotOpenChoices(input: {
  localRootId: string | null;
  localOpenChoiceCount: number;
  roots: readonly RootInfo[];
  botStates: ReadonlyMap<string, RootBotSummary>;
  computerFilter: string | null;
}): number {
  const { localRootId, localOpenChoiceCount, roots, botStates, computerFilter } = input;
  let total = 0;
  if (localRootId !== null && (computerFilter === null || computerFilter === localRootId)) {
    total += Math.max(0, localOpenChoiceCount);
  }
  for (const root of roots) {
    if (!root.connected) continue;
    if (localRootId !== null && root.rootId === localRootId) continue;
    if (computerFilter !== null && root.rootId !== computerFilter) continue;
    const state = botStates.get(root.rootId);
    const openChoices = Math.max(0, state?.openChoiceCount ?? 0);
    const waitingWorkers =
      state?.workers.filter((w) => !w.archived && w.activity === 'waiting').length ?? 0;
    total += openChoices + waitingWorkers;
  }
  return total;
}

export async function selectBotOnRoot(input: {
  rootId: string;
  activeSessionId: () => string | null;
  ensureBotSession: (rootId: string) => Promise<string | null>;
  switchSelection: (ref: ScopedSessionRef, current: () => boolean) => Promise<boolean>;
  current: () => boolean;
}): Promise<boolean> {
  const { rootId, activeSessionId, ensureBotSession, switchSelection, current } = input;
  const active = activeSessionId();
  const sessionId = active ?? (await ensureBotSession(rootId));
  if (!sessionId || !current()) return false;
  return switchSelection(
    { rootId, sessionId, kind: 'agent' },
    active ? () => current() && activeSessionId() === active : current,
  );
}

export function resolveMultiComputerTargetRoot(input: {
  computerFilter: string | null;
  activeRootId: string | null;
  localRootId: string | null;
  roots: readonly RootInfo[];
}): string | null {
  const { computerFilter, activeRootId, localRootId, roots } = input;
  const usable = (id: string | null): string | null => {
    if (!id) return null;
    const found = roots.find((r) => r.rootId === id);
    if (!found) return id === localRootId ? id : null;
    return found.connected && found.endpoints.includes('agent') ? found.rootId : null;
  };
  return (
    usable(computerFilter) ??
    usable(activeRootId) ??
    usable(localRootId) ??
    roots.find((r) => r.connected && r.endpoints.includes('agent'))?.rootId ??
    localRootId
  );
}

/**
 * Single source of truth for multi-computer mark-all-read targets across the
 * local Host and connected remote/WSL Roots, respecting the active computer filter.
 */
export function collectMultiComputerUnreadTargets<
  T extends { id: string; archived: boolean; hasUnread: boolean; tailMessageId?: string | null },
>(input: {
  localRootId: string | null;
  localUnread: UnreadSummary<T>;
  roots: readonly RootInfo[];
  remoteUnreadRows: readonly ScopedCatalogRow[];
  botStates: ReadonlyMap<string, RootBotSummary>;
  computerFilter: string | null;
}): {
  readonly includeLocal: boolean;
  readonly localSessions: readonly T[];
  readonly localBot: { readonly sessionId: string; readonly through: number } | null;
  readonly remoteRootIds: readonly string[];
  readonly remoteTargets: readonly FleetMarkReadTarget[];
  readonly hasAny: boolean;
} {
  const { localRootId, localUnread, roots, remoteUnreadRows, botStates, computerFilter } = input;
  const includeLocal =
    localRootId !== null && (computerFilter === null || computerFilter === localRootId);
  const localSessions = includeLocal
    ? localUnread.sessions.filter((session) => !session.archived && Boolean(session.tailMessageId))
    : [];
  const localBot = includeLocal ? localUnread.bot : null;

  const connectedRemoteRoots = new Set<string>();
  for (const root of roots) {
    if (!root.connected || !root.endpoints.includes('agent')) continue;
    if (localRootId !== null && root.rootId === localRootId) continue;
    if (computerFilter !== null && root.rootId !== computerFilter) continue;
    connectedRemoteRoots.add(root.rootId);
  }

  const remoteTargets: FleetMarkReadTarget[] = [];
  const seenSessionKeys = new Set<string>();
  for (const row of remoteUnreadRows) {
    const rootId = row.ref.rootId;
    if (!connectedRemoteRoots.has(rootId)) continue;
    const session = row.session;
    if (session.archived || !session.hasUnread || !session.tailMessageId) continue;
    const botId = botStates.get(rootId)?.sessionId ?? null;
    if (isBotFamilySession(session, botId)) continue;
    const key = remoteRowKey(row.ref);
    if (seenSessionKeys.has(key)) continue;
    seenSessionKeys.add(key);
    remoteTargets.push({ kind: 'session', rootId, sessionId: row.ref.sessionId });
  }

  for (const rootId of connectedRemoteRoots) {
    const bot = botStates.get(rootId);
    if (!bot?.unread || !bot.sessionId || bot.unreadThrough == null) continue;
    remoteTargets.push({
      kind: 'bot',
      rootId,
      sessionId: bot.sessionId,
      through: bot.unreadThrough,
      markSessionRead: Boolean(bot.hasUnreadSessionRow),
    });
  }

  return {
    includeLocal,
    localSessions,
    localBot,
    remoteRootIds: [...connectedRemoteRoots],
    remoteTargets,
    hasAny: localSessions.length > 0 || localBot !== null || remoteTargets.length > 0,
  };
}

/**
 * Collect connected remote unread sessions owned by a project group, including
 * pinned sessions whose workspace belongs to any of the group's remote checkouts.
 */
export function collectRemoteProjectUnreadTargets(input: {
  group: Pick<UnifiedSidebarGroup, 'sessions' | 'checkouts'>;
  localRootId: string | null;
  roots: readonly RootInfo[];
  remoteRows: readonly ScopedCatalogRow[];
  botStates: ReadonlyMap<string, RootBotSummary>;
}): FleetMarkReadTarget[] {
  const { group, localRootId, roots, remoteRows, botStates } = input;
  const connected = new Set(
    roots
      .filter(
        (root) =>
          root.connected &&
          root.endpoints.includes('agent') &&
          (localRootId === null || root.rootId !== localRootId),
      )
      .map((root) => root.rootId),
  );
  const groupKeys = new Set(group.sessions.filter(isRemoteRowKey));
  const checkouts = group.checkouts.filter((checkout) => connected.has(checkout.rootId));
  const seen = new Set<string>();
  const targets: FleetMarkReadTarget[] = [];
  for (const row of remoteRows) {
    const rootId = row.ref.rootId;
    if (!connected.has(rootId)) continue;
    const session = row.session;
    if (session.archived || !session.hasUnread || !session.tailMessageId) continue;
    const botId = botStates.get(rootId)?.sessionId ?? null;
    if (isBotFamilySession(session, botId)) continue;
    const key = remoteRowKey(row.ref);
    if (seen.has(key)) continue;
    const matchesCheckout =
      groupKeys.has(key) ||
      checkouts.some(
        (checkout) =>
          checkout.rootId === rootId &&
          (checkout.projectId != null
            ? session.workspace.projectId === checkout.projectId
            : session.workspace.projectId == null && checkoutPath(session) === checkout.path),
      );
    if (!matchesCheckout) continue;
    seen.add(key);
    targets.push({ kind: 'session', rootId, sessionId: row.ref.sessionId });
  }
  return targets;
}
