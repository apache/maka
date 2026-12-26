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

import type {
  AgentSession,
  AgentRecallPassage,
} from '../../../../packages/plugin-sdk/src/index.js';
import type { BrowserProject } from './browsing';
import type { ConversationGroup, CustomGroupItem } from './conversationGroups';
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
import {
  normalizeSessionGroupName,
  type LogicalSessionGroup,
  type SessionGroup,
  type SessionGroupBacking,
} from './sessionGroupCore.ts';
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
  /** Logical cross-host or single-host backing for custom session groups. */
  logicalGroup?: LogicalSessionGroup | null;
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
  localCustomGroups?: readonly SessionGroup[];
  remoteSessionGroups?: ReadonlyMap<string, readonly SessionGroup[]>;
  showEmptyUngrouped?: boolean;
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
    localCustomGroups,
    remoteSessionGroups,
    showEmptyUngrouped = false,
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

  const hasRemoteCustomGroups =
    sortMode === 'group' &&
    filter === 'all' &&
    remoteSessionGroups !== undefined &&
    [...remoteSessionGroups.entries()].some(
      ([rId, list]) =>
        list.length > 0 &&
        (localRootId === null || rId !== localRootId) &&
        (computerFilter === null || rId === computerFilter),
    );

  // Fast path: single-computer local only (or archived filter where remote mirrors don't apply).
  const hasRemoteEntries =
    filteredRemoteRows.length > 0 ||
    hasRemoteCustomGroups ||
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
      logicalGroup:
        g.customGroup && localRootId
          ? {
              key: `root:${localRootId}:${g.customGroup.id}`,
              name: g.customGroup.name,
              backing: [
                { rootId: localRootId, groupId: g.customGroup.id, name: g.customGroup.name },
              ],
              primary: { rootId: localRootId, groupId: g.customGroup.id, name: g.customGroup.name },
            }
          : null,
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
        logicalGroup: null,
        pinned: true,
        nested: new Set(),
        sessions: pinnedSessions,
        checkouts: [],
        headerComputer: null,
        remoteOnly: false,
      });
    }

    const localCustomSidebarGroups = localGroups.filter(
      (g) => !g.pinned && g.key !== 'ungrouped' && g.customGroup !== null,
    );
    const resolvedLocalCustomGroups =
      localCustomGroups ??
      localCustomSidebarGroups.map((g) => g.customGroup).filter((g) => g !== null);

    const groupedRemoteKeys = new Set<string>();

    if (computerFilter !== null) {
      // Single-computer mode: show this specific Host's own (rootId, groupId) buckets without cross-host merging.
      if (includeLocal && localRootId !== null) {
        for (const g of localCustomSidebarGroups) {
          const cg = g.customGroup!;
          const backing: SessionGroupBacking = {
            rootId: localRootId,
            groupId: cg.id,
            name: cg.name,
          };
          groups.push({
            ...g,
            logicalGroup: {
              key: `root:${localRootId}:${cg.id}`,
              name: cg.name,
              backing: [backing],
              primary: backing,
            },
            checkouts: [],
            headerComputer: null,
            remoteOnly: false,
          });
        }
      } else if (
        localRootId === null &&
        activeRootId === computerFilter &&
        !remoteSessionGroups?.has(computerFilter)
      ) {
        // Web fallback when caller only supplies active Host groups via localGroups.
        for (const g of localCustomSidebarGroups) {
          const cg = g.customGroup!;
          const mappedSessions: string[] = [];
          const mappedNested = new Set<string>();
          for (const id of g.sessions) {
            const rKey = remoteRowKey({ rootId: computerFilter, sessionId: id });
            if (!entriesByKey.has(rKey)) continue;
            mappedSessions.push(rKey);
            groupedRemoteKeys.add(rKey);
            if (g.nested.has(id)) mappedNested.add(rKey);
          }
          const backing: SessionGroupBacking = {
            rootId: computerFilter,
            groupId: cg.id,
            name: cg.name,
          };
          groups.push({
            ...g,
            sessions: mappedSessions,
            nested: mappedNested,
            logicalGroup: {
              key: `root:${computerFilter}:${cg.id}`,
              name: cg.name,
              backing: [backing],
              primary: backing,
            },
            checkouts: [],
            headerComputer: null,
            remoteOnly: false,
          });
        }
      } else {
        const hostGroups = remoteSessionGroups?.get(computerFilter) ?? [];
        const sessionsByGroupId = new Map<string, string[]>();
        for (const cg of hostGroups) sessionsByGroupId.set(cg.id, []);
        for (const row of filteredRemoteRows) {
          if (row.session.pinned) continue;
          const gid = row.session.groupId;
          if (!gid) continue;
          const bucket = sessionsByGroupId.get(gid);
          if (!bucket) continue;
          const rKey = remoteRowKey(row.ref);
          bucket.push(rKey);
          groupedRemoteKeys.add(rKey);
        }
        for (const cg of hostGroups) {
          const bucket = sortKeysByUpdatedDesc(sessionsByGroupId.get(cg.id) ?? []);
          const backing: SessionGroupBacking = {
            rootId: computerFilter,
            groupId: cg.id,
            name: cg.name,
          };
          groups.push({
            key: `custom:${computerFilter}:${cg.id}`,
            name: cg.name,
            path: null,
            project: null,
            customGroup: cg,
            logicalGroup: {
              key: `root:${computerFilter}:${cg.id}`,
              name: cg.name,
              backing: [backing],
              primary: backing,
            },
            pinned: false,
            nested: new Set(),
            sessions: bucket,
            checkouts: [],
            headerComputer: null,
            remoteOnly: true,
          });
        }
      }
    } else {
      // All-computers mode: merge custom groups across Hosts by normalized name.
      type LogicalBucket = {
        norm: string;
        name: string;
        representative: CustomGroupItem;
        backing: SessionGroupBacking[];
        hasLocalBacking: boolean;
        localOrdered: string[];
        localNested: Set<string>;
        remoteKeys: string[];
      };
      const logicalOrder: LogicalBucket[] = [];
      const logicalByNorm = new Map<string, LogicalBucket>();
      const bucketByRootGroup = new Map<string, LogicalBucket>();
      const seenRootGroup = new Set<string>();

      const registerGroup = (
        rId: string,
        cg: CustomGroupItem,
        isLocalRoot: boolean,
      ): LogicalBucket => {
        const norm = normalizeSessionGroupName(cg.name);
        let bucket = logicalByNorm.get(norm);
        if (!bucket) {
          bucket = {
            norm,
            name: cg.name,
            representative: cg,
            backing: [],
            hasLocalBacking: isLocalRoot,
            localOrdered: [],
            localNested: new Set(),
            remoteKeys: [],
          };
          logicalByNorm.set(norm, bucket);
          logicalOrder.push(bucket);
        } else if (isLocalRoot) {
          bucket.hasLocalBacking = true;
        }
        const rgKey = `${rId}\0${cg.id}`;
        if (!seenRootGroup.has(rgKey)) {
          seenRootGroup.add(rgKey);
          bucket.backing.push({ rootId: rId, groupId: cg.id, name: cg.name });
        }
        bucketByRootGroup.set(rgKey, bucket);
        return bucket;
      };

      // 1. Register local Host custom groups first (preserves local ordering and nested bubbles).
      if (includeLocal && localRootId !== null) {
        for (const cg of resolvedLocalCustomGroups) {
          registerGroup(localRootId, cg, true);
        }
        for (const g of localCustomSidebarGroups) {
          const cg = g.customGroup!;
          const bucket = registerGroup(localRootId, cg, true);
          const seenLocal = new Set(bucket.localOrdered);
          for (const id of g.sessions) {
            if (seenLocal.has(id)) continue;
            seenLocal.add(id);
            bucket.localOrdered.push(id);
            if (g.nested.has(id)) bucket.localNested.add(id);
          }
        }
      } else if (localRootId === null && activeRootId && !remoteSessionGroups?.has(activeRootId)) {
        // Web fallback when active Host's custom groups come only through localGroups.
        for (const g of localCustomSidebarGroups) {
          const cg = g.customGroup!;
          const bucket = registerGroup(activeRootId, cg, false);
          for (const id of g.sessions) {
            const rKey = remoteRowKey({ rootId: activeRootId, sessionId: id });
            if (!entriesByKey.has(rKey)) continue;
            bucket.localOrdered.push(rKey);
            groupedRemoteKeys.add(rKey);
            if (g.nested.has(id)) bucket.localNested.add(rKey);
          }
        }
      }

      // 2. Register remote Host custom groups in root order, then any remaining map entries.
      if (remoteSessionGroups) {
        const orderedRemoteIds: string[] = [];
        const seenIds = new Set<string>();
        for (const r of roots) {
          if (localRootId !== null && r.rootId === localRootId) continue;
          if (!remoteSessionGroups.has(r.rootId)) continue;
          seenIds.add(r.rootId);
          orderedRemoteIds.push(r.rootId);
        }
        for (const rId of remoteSessionGroups.keys()) {
          if (localRootId !== null && rId === localRootId) continue;
          if (seenIds.has(rId)) continue;
          seenIds.add(rId);
          orderedRemoteIds.push(rId);
        }
        for (const rId of orderedRemoteIds) {
          const hostGroups = remoteSessionGroups.get(rId) ?? [];
          for (const cg of hostGroups) {
            registerGroup(rId, cg, false);
          }
        }
      }

      // 3. Assign non-pinned remote rows into their matching logical group.
      for (const row of filteredRemoteRows) {
        if (row.session.pinned) continue;
        const rKey = remoteRowKey(row.ref);
        if (groupedRemoteKeys.has(rKey)) continue;
        const gid = row.session.groupId;
        if (!gid) continue;
        const bucket = bucketByRootGroup.get(`${row.ref.rootId}\0${gid}`);
        if (!bucket) continue;
        bucket.remoteKeys.push(rKey);
        groupedRemoteKeys.add(rKey);
      }

      // 4. Materialize UnifiedSidebarGroup rows.
      for (const bucket of logicalOrder) {
        const primary = bucket.backing[0]!;
        const hasAnchorBacking =
          bucket.hasLocalBacking ||
          (localRootId === null &&
            activeRootId !== null &&
            bucket.backing.some((entry) => entry.rootId === activeRootId));
        const groupKey = hasAnchorBacking
          ? `custom:${primary.groupId}`
          : `custom:logical:${bucket.norm}`;
        const sessions =
          bucket.localOrdered.length > 0
            ? mergeKeepingNested(bucket.localOrdered, bucket.localNested, bucket.remoteKeys)
            : sortKeysByUpdatedDesc([...bucket.remoteKeys]);
        groups.push({
          key: groupKey,
          name: bucket.name,
          path: null,
          project: null,
          customGroup: bucket.representative,
          logicalGroup: {
            key: `name:${bucket.norm}`,
            name: bucket.name,
            backing: bucket.backing,
            primary,
          },
          pinned: false,
          nested: new Set(bucket.localNested),
          sessions,
          checkouts: [],
          headerComputer: null,
          remoteOnly: !bucket.hasLocalBacking,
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
      showEmptyUngrouped ||
      (includeLocal && localGroups.some((g) => g.key === 'ungrouped'))
    ) {
      groups.push({
        key: 'ungrouped',
        name: 'Ungrouped',
        path: null,
        project: null,
        customGroup: null,
        logicalGroup: null,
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
  readonly session?: CatalogSession | null;
  readonly activeWorkers?: readonly CatalogSession[];
  readonly workers: readonly CatalogSession[];
  readonly workerReceipts?: ReadonlyMap<string, import('./botTranscriptCore').ObservedState>;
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

type ComputerTarget = {
  computerFilter: string | null;
  activeRootId: string | null;
  localRootId: string | null;
  roots: readonly RootInfo[];
};

export function resolveSidebarSearch(input: ComputerTarget, mounted: boolean) {
  const preferred = input.computerFilter ?? input.activeRootId;
  const root = input.roots.find((item) => item.rootId === preferred);
  if (root?.mirrored && !root.connected) return { kind: 'mirror' } as const;
  const rootId = resolveMultiComputerTargetRoot(input);
  if (!rootId) return { kind: 'unavailable' } as const;
  if (mounted && rootId === input.activeRootId) return { kind: 'session' } as const;
  return { kind: 'shell', rootId } as const;
}

export type RecallResult =
  | { kind: 'title'; session: AgentSession }
  | { kind: 'passage'; passage: AgentRecallPassage };

export function recallDestination(rootId: string, result: RecallResult) {
  const session = result.kind === 'title' ? result.session : result.passage.session;
  const ref: ScopedSessionRef = { rootId, sessionId: session.id, kind: session.kind };
  if (result.kind === 'title') return { ref };
  const { anchorMessageId, anchorPosition, through } = result.passage;
  return { ref, anchor: { messageId: anchorMessageId, position: anchorPosition, through } };
}

export function resolveMultiComputerTargetRoot(input: ComputerTarget): string | null {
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

export function buildLogicalSessionGroups(input: {
  localRootId: string | null;
  activeRootId?: string | null;
  roots: readonly Pick<RootInfo, 'rootId'>[];
  localGroups: readonly SessionGroup[];
  remoteSessionGroups?: ReadonlyMap<string, readonly SessionGroup[]>;
  computerFilter: string | null;
}): LogicalSessionGroup[] {
  const {
    localRootId,
    activeRootId = localRootId,
    roots,
    localGroups,
    remoteSessionGroups,
    computerFilter,
  } = input;
  if (computerFilter !== null) {
    const isLocalHost = localRootId !== null && computerFilter === localRootId;
    const list =
      isLocalHost ||
      (localRootId === null &&
        activeRootId === computerFilter &&
        !remoteSessionGroups?.has(computerFilter))
        ? localGroups
        : (remoteSessionGroups?.get(computerFilter) ?? []);
    return list.map((cg) => {
      const backing: SessionGroupBacking = {
        rootId: computerFilter,
        groupId: cg.id,
        name: cg.name,
      };
      return {
        key: `root:${computerFilter}:${cg.id}`,
        name: cg.name,
        backing: [backing],
        primary: backing,
      };
    });
  }
  const order: Array<{ norm: string; name: string; backing: SessionGroupBacking[] }> = [];
  const byNorm = new Map<string, { norm: string; name: string; backing: SessionGroupBacking[] }>();
  const seen = new Set<string>();
  const add = (rId: string, cg: SessionGroup) => {
    const norm = normalizeSessionGroupName(cg.name);
    if (!norm) return;
    let bucket = byNorm.get(norm);
    if (!bucket) {
      bucket = { norm, name: cg.name, backing: [] };
      byNorm.set(norm, bucket);
      order.push(bucket);
    }
    const key = `${rId}\0${cg.id}`;
    if (!seen.has(key)) {
      seen.add(key);
      bucket.backing.push({ rootId: rId, groupId: cg.id, name: cg.name });
    }
  };
  if (localRootId !== null) {
    for (const cg of localGroups) add(localRootId, cg);
  } else if (activeRootId && !remoteSessionGroups?.has(activeRootId)) {
    for (const cg of localGroups) add(activeRootId, cg);
  }
  if (remoteSessionGroups) {
    const orderedIds: string[] = [];
    const visited = new Set<string>();
    for (const r of roots) {
      if (localRootId !== null && r.rootId === localRootId) continue;
      if (!remoteSessionGroups.has(r.rootId)) continue;
      visited.add(r.rootId);
      orderedIds.push(r.rootId);
    }
    for (const rId of remoteSessionGroups.keys()) {
      if (localRootId !== null && rId === localRootId) continue;
      if (visited.has(rId)) continue;
      visited.add(rId);
      orderedIds.push(rId);
    }
    for (const rId of orderedIds) {
      for (const cg of remoteSessionGroups.get(rId) ?? []) add(rId, cg);
    }
  }
  return order.map((bucket) => ({
    key: `name:${bucket.norm}`,
    name: bucket.name,
    backing: bucket.backing,
    primary: bucket.backing[0]!,
  }));
}

export function collectLogicalGroupUnreadTargets<
  Local extends {
    id: string;
    archived?: boolean;
    hasUnread?: boolean;
    groupId?: string | null;
    tailMessageId?: string | null;
  },
>(input: {
  logicalGroup: LogicalSessionGroup;
  localRootId: string | null;
  localCandidates: readonly Local[];
  remoteCandidates: readonly ScopedCatalogRow[];
  isRootConnected(rootId: string): boolean;
}): { localSessions: Local[]; remoteTargets: FleetMarkReadTarget[] } {
  const backingKeys = new Set(
    input.logicalGroup.backing.map((entry) => `${entry.rootId}\0${entry.groupId}`),
  );
  const localSessions: Local[] = [];
  const seenLocal = new Set<string>();
  if (input.localRootId !== null) {
    for (const session of input.localCandidates) {
      if (
        seenLocal.has(session.id) ||
        session.archived ||
        !session.hasUnread ||
        !session.tailMessageId ||
        !session.groupId
      ) {
        continue;
      }
      if (!backingKeys.has(`${input.localRootId}\0${session.groupId}`)) continue;
      seenLocal.add(session.id);
      localSessions.push(session);
    }
  }
  const remoteTargets: FleetMarkReadTarget[] = [];
  const seenRemote = new Set<string>();
  for (const row of input.remoteCandidates) {
    const { rootId, sessionId } = row.ref;
    if (input.localRootId !== null && rootId === input.localRootId) continue;
    if (!input.isRootConnected(rootId)) continue;
    const s = row.session;
    if (s.archived || !s.hasUnread || !s.tailMessageId || !s.groupId) continue;
    if (!backingKeys.has(`${rootId}\0${s.groupId}`)) continue;
    const k = `${rootId}\0${sessionId}`;
    if (seenRemote.has(k)) continue;
    seenRemote.add(k);
    remoteTargets.push({ kind: 'session', rootId, sessionId });
  }
  return { localSessions, remoteTargets };
}
