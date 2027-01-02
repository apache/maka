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

import type { AgentProject, AgentSession } from '../../../../packages/plugin-sdk/src/index.js';
import type { RootInfo as NativeRootInfo, WslEnvironmentInfo } from 'maka/host';
export type { WslEnvironmentInfo };

export type ScopedSessionRef = Readonly<{
  rootId: string;
  sessionId: string;
  kind: AgentSession['kind'];
}>;
export type RootConnectionState =
  | 'local'
  | 'direct'
  | 'relay'
  | 'connecting'
  | 'reconnecting'
  | 'offline';

export type RootInfo = Omit<NativeRootInfo, 'kind' | 'state' | 'serverConnectFailure'> & {
  kind: 'local' | 'wsl' | 'remote';
  state?: RootConnectionState;
  rttMs?: number | null;
  lastError?: string | null;
  serverConnectFailure?: string | null;
  wslDistro?: string | null;
};

export function runtimeAdmission(
  root: Pick<RootInfo, 'rootId' | 'connected' | 'admission' | 'state'>,
  requested: boolean,
  previous: string | undefined,
  ready: boolean,
) {
  if (!root.connected) return requested && root.state === 'reconnecting' ? previous : undefined;
  const admission = root.admission ?? root.rootId;
  return requested || (ready && previous === admission) ? admission : undefined;
}

export function creationTarget(roots: readonly RootInfo[], selectedRootId: string | undefined) {
  return selectedRootId === undefined
    ? roots.find(({ kind }) => kind === 'local')
    : roots.find(({ rootId }) => rootId === selectedRootId);
}
export type CatalogSession = Pick<
  AgentSession,
  'id' | 'kind' | 'title' | 'updatedAt' | 'pinned' | 'activity' | 'workspace'
> &
  Partial<
    Pick<
      AgentSession,
      | 'revision'
      | 'labels'
      | 'archived'
      | 'hasActiveChildren'
      | 'hasUnread'
      | 'unreadCount'
      | 'muted'
      | 'tailMessageId'
      | 'lastReadMessageId'
      | 'lastRunTerminal'
      | 'appliedRole'
      | 'backend'
      | 'groupId'
      | 'homeRoom'
      | 'homeRoomTitle'
      | 'homeRoomSessionId'
      | 'parentSessionId'
      | 'ancestorIds'
      | 'bakaChat'
    >
  >;
export type CatalogProject = Pick<AgentProject, 'name' | 'path' | 'available' | 'archived'> & {
  reference: { id: string };
};
export type ScopedCatalogRow = {
  ref: ScopedSessionRef;
  session: CatalogSession;
  mirrored?: boolean;
};
export type CatalogSource = {
  rootId: string;
  sessions: readonly CatalogSession[];
  after: string | null;
};

export const sessionKey = ({ rootId, sessionId }: Pick<ScopedSessionRef, 'rootId' | 'sessionId'>) =>
  JSON.stringify([rootId, sessionId]);

export const checkoutKey = (rootId: string, path: string) => JSON.stringify([rootId, path]);

export function checkoutPath(session: CatalogSession): string {
  return session.workspace.worktree?.directory ?? session.workspace.path;
}

const compare = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);

function compareHeads(a: ScopedCatalogRow, b: ScopedCatalogRow) {
  return (
    Number(b.session.pinned) - Number(a.session.pinned) ||
    b.session.updatedAt - a.session.updatedAt ||
    compare(a.ref.sessionId, b.ref.sessionId) ||
    compare(a.ref.rootId, b.ref.rootId)
  );
}

/** Compare exposed head rows while preserving each Host's cursor order. */
export function mergeCatalogHeads(sources: readonly CatalogSource[], limit: number) {
  const rows: ScopedCatalogRow[] = [];
  const cursors = sources.map((source) => ({ source, index: 0 }));
  while (rows.length < limit) {
    let winner: (typeof cursors)[number] | undefined;
    let head: ScopedCatalogRow | undefined;
    for (const cursor of cursors) {
      const { source, index } = cursor;
      const session = source.sessions[index];
      if (!session) {
        // A source's unseen head can rank ahead of any of the known heads.
        if (source.after !== null) return { rows, waitingFor: source.rootId, hasMore: true };
        continue;
      }
      const candidate = {
        ref: { rootId: source.rootId, sessionId: session.id, kind: session.kind },
        session,
      };
      if (!head || compareHeads(candidate, head) < 0) {
        head = candidate;
        winner = cursor;
      }
    }
    if (!head || !winner) break;
    rows.push(head);
    winner.index++;
  }
  return {
    rows,
    waitingFor: null,
    hasMore: cursors.some(
      ({ source, index }) => index < source.sessions.length || source.after !== null,
    ),
  };
}

type RepositoryIdentity = { host: string; owner: string; repo: string };

function repositoryKey(authority: string, rawPath: string) {
  const host = authority.slice(authority.lastIndexOf('@') + 1).toLowerCase();
  if (!/^(?:[a-z0-9][a-z0-9.-]*|\[[a-f0-9:]+\])(?::[0-9]+)?$/.test(host)) return null;
  const path = rawPath
    .split(/[?#]/, 1)[0]!
    .replace(/^\/+|\/+$/g, '')
    .replace(/\.git$/, '');
  const segments = path.split('/');
  if (
    segments.length < 2 ||
    segments.some((part) => !/^[a-z0-9_.~-]+$/i.test(part) || part === '.' || part === '..')
  )
    return null;
  const normalized = host === 'github.com' ? path.toLowerCase() : path;
  return `${host}/${normalized}`;
}

/** Project identity is comparable across protocols and never contains userinfo. */
export function normalizeRepositoryIdentity(remote: string | RepositoryIdentity) {
  if (typeof remote !== 'string')
    return repositoryKey(remote.host, `${remote.owner}/${remote.repo}`);
  const value = remote.trim();
  const url = /^(https?|ssh|git):\/\/([^/]+)\/(.+)$/i.exec(value);
  if (url) {
    const defaultPort = { http: 80, https: 443, ssh: 22, git: 9418 }[
      url[1]!.toLowerCase() as 'http' | 'https' | 'ssh' | 'git'
    ];
    return repositoryKey(url[2]!.replace(new RegExp(`:${defaultPort}$`), ''), url[3]!);
  }
  if (value.includes('://')) return null;
  const scp = /^((?:[^@/\\:\s]+@)?(?:[a-z0-9][a-z0-9.-]*|\[[a-f0-9:]+\])):(.+)$/i.exec(value);
  if (!scp || /^[a-z]:/i.test(value)) return null;
  return repositoryKey(scp[1]!, scp[2]!);
}

export type ProjectCheckout = { rootId: string; path: string; projectId: string | null };
export type LogicalProjectGroup = {
  key: string;
  name: string;
  checkouts: ProjectCheckout[];
  sessions: ScopedCatalogRow[];
};

export function groupLogicalProjects(
  rows: readonly ScopedCatalogRow[],
  projects: ReadonlyMap<string, readonly CatalogProject[]>,
  identities: ReadonlyMap<string, string | null>,
): LogicalProjectGroup[] {
  const groups = new Map<string, LogicalProjectGroup>();
  const registrations = new Map<string, CatalogProject>();
  const added = new Set<string>();

  const groupFor = (
    checkout: ProjectCheckout,
    repo: string | null | undefined,
    fallbackKey: string,
    name?: string,
  ) => {
    const { rootId, path, projectId } = checkout;
    const checkoutId = checkoutKey(rootId, path);
    const key = repo ? `repo:${repo}` : fallbackKey;
    let group = groups.get(key);
    if (!group) {
      group = { key, name: repo?.split('/').at(-1) ?? name ?? path, checkouts: [], sessions: [] };
      groups.set(key, group);
    }
    if (!added.has(checkoutId)) {
      added.add(checkoutId);
      group.checkouts.push({ rootId, path, projectId });
    }
    return group;
  };

  for (const [rootId, list] of projects) {
    for (const project of list) {
      registrations.set(checkoutKey(rootId, project.reference.id), project);
    }
  }
  for (const row of rows) {
    const { rootId } = row.ref;
    const rawPath = checkoutPath(row.session);
    const id = row.session.workspace.projectId;
    const project = id == null ? undefined : registrations.get(checkoutKey(rootId, id));
    // Sessions belonging to a registered project roll up to that project's checkout
    // instead of spawning duplicate project groups/checkouts for ephemeral or deleted worktrees.
    const path = project?.path ?? rawPath;
    const projectId = project?.path === path && project.available ? (id ?? null) : null;
    const repo =
      identities.get(checkoutKey(rootId, path)) ??
      (rawPath !== path ? identities.get(checkoutKey(rootId, rawPath)) : undefined) ??
      (row.session.workspace.path !== path && row.session.workspace.path !== rawPath
        ? identities.get(checkoutKey(rootId, row.session.workspace.path))
        : undefined);
    const fallbackKey =
      id != null ? `project:${checkoutKey(rootId, id)}` : `checkout:${checkoutKey(rootId, path)}`;
    groupFor({ rootId, path, projectId }, repo, fallbackKey, project?.name).sessions.push(row);
  }
  for (const [rootId, list] of projects) {
    for (const project of list) {
      if (project.path !== null && project.available && !project.archived) {
        const repo = identities.get(checkoutKey(rootId, project.path));
        const fallbackKey = `project:${checkoutKey(rootId, project.reference.id)}`;
        groupFor(
          { rootId, path: project.path, projectId: project.reference.id },
          repo,
          fallbackKey,
          project.name,
        );
      }
    }
  }
  return [...groups.values()];
}

export const SIDEBAR_AUTO_LOAD_THRESHOLD = 240;

export function shouldAutoLoadMore(
  offsetY: number,
  contentHeight: number,
  viewportHeight: number,
  threshold = SIDEBAR_AUTO_LOAD_THRESHOLD,
): boolean {
  if (viewportHeight <= 0 || contentHeight <= 0) return false;
  return contentHeight - viewportHeight - offsetY <= threshold;
}

export type AutoLoadRequest<K = string> = {
  /** Visible row count when the paging demand began. */
  startVisibleRows: number;
  /** Context key (scope/filter/collapsed signature) that owns this demand. */
  contextKey: K;
  /** Number of raw pages already fetched for this demand without visible progress. */
  pagesWithoutProgress: number;
};

/**
 * Evaluates whether a sidebar list should keep paging, clear its satisfied demand,
 * or start an underfill demand.
 *
 * Driven by **visible row progress + remaining paging demand**, never a fixed
 * 3-page cutoff that would deadlock NSH List's `onLoadMore` on identical row counts
 * when a large collapsed/capped project spans multiple pages before the next project.
 */
export function evaluateAutoLoad<K>(state: {
  request: AutoLoadRequest<K> | null;
  contextKey: K;
  visibleRows: number;
  viewportRows: number;
  hasMore: boolean;
  loading: boolean;
  blocked: boolean;
}):
  | { kind: 'clear' }
  | { kind: 'start'; next: AutoLoadRequest<K> }
  | { kind: 'fetch' }
  | { kind: 'idle' } {
  const { request, contextKey, visibleRows, viewportRows, hasMore, loading, blocked } = state;
  if (request) {
    if (request.contextKey !== contextKey || !hasMore || visibleRows > request.startVisibleRows) {
      return { kind: 'clear' };
    }
    if (visibleRows < request.startVisibleRows) {
      return {
        kind: 'start',
        next: {
          startVisibleRows: visibleRows,
          contextKey,
          pagesWithoutProgress: 0,
        },
      };
    }
    if (loading || blocked) return { kind: 'idle' };
    return { kind: 'fetch' };
  }
  if (loading || blocked || !hasMore) return { kind: 'idle' };
  if (viewportRows > 0 && visibleRows < viewportRows) {
    return {
      kind: 'start',
      next: {
        startVisibleRows: visibleRows,
        contextKey,
        pagesWithoutProgress: 0,
      },
    };
  }
  return { kind: 'idle' };
}

export function toggleCollapsedGroup(current: ReadonlySet<string>, key: string): Set<string> {
  const next = new Set(current);
  if (!next.delete(key)) next.add(key);
  return next;
}
