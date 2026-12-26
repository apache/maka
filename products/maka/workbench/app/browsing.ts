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

import { createText, errorMessage, errorText, isObservationCancelled, UiError } from './text';
import { batch, cleanup, computed, platform, signal } from 'nsh';
import { mergeMountedCatalogHead, updateMountedCatalogStatus } from './catalogStatus';
import type { Host } from './host';
import type { SessionGroup, SessionGroupsView } from './sessionGroups';
import type {
  AgentSessionListScope,
  AgentSessionFilter,
  AgentSession,
  AgentSessionKind,
  AgentSessionPage,
  AgentProject,
  AgentProjectsPage,
  AgentProjectsRead,
  AgentProjectCursor,
  AgentWorkspaceSelection,
  AgentSessionPosition,
} from '../../../../packages/plugin-sdk/src/index.js';

export type BrowserScope = AgentSessionListScope;
export type BrowserFilter = 'all' | 'archived' | 'needs_you';
export type BrowserSession = AgentSession;
export type BrowserProject = AgentProject;
export type BrowserSessionGroup = SessionGroup;
export type BrowserWorkspace = AgentWorkspaceSelection;

export type Browsing = {
  scope(): BrowserScope;
  filter(): BrowserFilter;
  sessions(): BrowserSession[];
  groupedSessions(): BrowserSession[];
  needsYouCount(): number;
  projects(): BrowserProject[];
  sessionGroups(): BrowserSessionGroup[];
  sessionGroupsLoaded(): boolean;
  sessionGroupsError(): string;
  hasMore(): boolean;
  loading(): boolean;
  error(): string;
  projectError(): string;
  setScope(scope: BrowserScope): void;
  setFilter(filter: BrowserFilter): void;
  acquireGroupedSessions(): () => void;
  loadMore(): Promise<'advanced' | 'waiting' | 'complete'>;
  refresh(): Promise<void>;
};

type SessionPage = AgentSessionPage;
type ProjectCursor = AgentProjectCursor;
type ProjectsPage = AgentProjectsPage;
type Subscription = {
  next(): Promise<SessionPage | null>;
  close(): Promise<void>;
};
type GroupSubscription = {
  next(): Promise<SessionGroupsView | null>;
  close(): Promise<void>;
};
type CatalogRead = {
  scope: BrowserScope;
  filter: BrowserFilter;
  stream: Subscription | null;
  reconnectTimer?: ReturnType<typeof setTimeout>;
  // Local read intent: the last published row and one requested next page.
  extent: string | null;
  extend: boolean;
  ready(): void;
};

const MAX_CLEAN_STREAM_ENDS = 5;
const STREAM_STABLE_MS = 1000;
const RETRYABLE_HTTP_STATUSES = new Set([408, 429, 500, 502, 503, 504]);
const REMOTE_REJECTION_PREFIX = 'Host rejected call or control request: ';

function isTransientConnectionFailure(reason: unknown): boolean {
  const raw = errorMessage(reason);
  const message = raw.startsWith(REMOTE_REJECTION_PREFIX)
    ? raw.slice(REMOTE_REJECTION_PREFIX.length)
    : raw;
  if (message === 'original Host registration is no longer available') return false;
  if (isObservationCancelled(message)) return true;
  if (
    message === 'Host is closing' ||
    message === 'Host deployment is closed' ||
    message === 'Host deployment is closing' ||
    message === 'Host admission is closed' ||
    message === 'Host session is closing' ||
    message === 'Host session is unavailable' ||
    message === 'Host subscription is closed' ||
    message === 'Host subscription reader is closed' ||
    message === 'Application transport is closing' ||
    message === 'application bindings are closing' ||
    message === 'co-located peer link closed' ||
    message === 'Host WebSocket closed during upgrade' ||
    message === 'Selected Host disconnected' ||
    message === 'Application channel ended before a complete frame' ||
    message.startsWith('transport I/O error:') ||
    message.startsWith('remote transport failed:') ||
    message.startsWith('Host protocol violation: Host closed channel mid-frame') ||
    message.startsWith('Host session handshake failed:') ||
    /^Root '[^']+' is disconnected$/.test(message) ||
    /^Co-located Root .+ (?:is disconnected|disconnected|link closed)$/.test(message)
  )
    return true;
  if (!(reason instanceof Error)) return false;
  if (reason.name === 'HostOfflineError') {
    const code = (reason as Error & { code?: unknown }).code;
    return code === 'host_offline' || code === 'stream_closed' || code === 'disconnected';
  }
  const status = (reason as Error & { status?: unknown }).status;
  return typeof status === 'number' && RETRYABLE_HTTP_STATUSES.has(status);
}

function mountedCatalog() {
  const mounted = signal(new Map<string, BrowserSession>(), { equals: false });
  let headCount = 0;
  return {
    sessions: computed(() => [...mounted().values()]),
    replace(rows: Map<string, BrowserSession>, nextHeadCount = rows.size) {
      headCount = nextHeadCount;
      mounted.set(rows);
    },
    append(incoming: readonly BrowserSession[]) {
      const rows = mounted();
      for (const row of incoming) rows.set(row.id, row);
      mounted.set(rows);
    },
    publishHead(page: SessionPage) {
      const rows = mounted();
      const updated = mergeMountedCatalogHead(rows, page.sessions, headCount);
      headCount = page.sessions.length;
      if (updated) mounted.set(rows);
    },
    publishStatus(page: SessionPage) {
      const rows = mounted();
      if (updateMountedCatalogStatus(rows, page.sessions)) mounted.set(rows);
    },
  };
}

// One mounted read projection serves the workspace browser and session picker.
// Host revisions own paging; these snapshots grant no mutation authority.
export function createBrowsing(
  host: Host,
  kind: AgentSessionKind = 'agent',
  options?: { sessionGroups?: boolean },
): Browsing {
  const enableSessionGroups = kind === 'agent' && Boolean(options?.sessionGroups);
  const scope = signal<BrowserScope>({ kind: 'all' });
  const filter = signal<BrowserFilter>('all');
  const catalog = mountedCatalog();
  const groupedCatalog = mountedCatalog();
  const sessions = catalog.sessions;
  const groupedSessions = groupedCatalog.sessions;
  const needsYouCount = signal(0);
  const projects = signal<BrowserProject[]>([]);
  const sessionGroups = signal<BrowserSessionGroup[]>([]);
  const sessionGroupsLoaded = signal(!enableSessionGroups);
  const hasMore = signal(false);
  const loading = signal(true);
  const error = createText();
  const projectError = createText();
  const groupWatchError = createText();
  const groupedSessionsError = createText();
  const sessionGroupsError = () => groupWatchError() || groupedSessionsError();
  let alive = true;
  let current: CatalogRead | null = null;
  let headRevision: string | null = null;
  let page: SessionPage | null = null;
  let continuation: SessionPage | null = null;
  let projectRead: object | null = null;
  let groupWatchToken: object | null = null;
  let groupWatchTimer: ReturnType<typeof setTimeout> | undefined;
  let groupStream: GroupSubscription | null = null;
  const groupedConsumers = new Set<symbol>();
  const groupedSessionsActive = () => groupedConsumers.size > 0;
  let groupedStreamToken: object | null = null;
  let groupedStreamTimer: ReturnType<typeof setTimeout> | undefined;
  let groupedStream: Subscription | null = null;
  const checkedMissingProjects = new Set<string>();
  let pendingProjectSync = false;
  const owns = (read: CatalogRead) => alive && current === read;
  const missingProjectIds = (list: readonly BrowserSession[]) => {
    const known = new Set(projects().map((project) => project.reference.id));
    const missing: string[] = [];
    for (const session of list) {
      const id = session.workspace?.projectId;
      if (id && !known.has(id) && !checkedMissingProjects.has(id)) missing.push(id);
    }
    return missing;
  };
  const syncMissingProjects = (list: readonly BrowserSession[]) => {
    if (!alive || missingProjectIds(list).length === 0) return;
    if (projectRead !== null) {
      pendingProjectSync = true;
      return;
    }
    void loadProjects();
  };
  // Only the ordinary Agent thread index is root-only (explicitly pinned and
  // orphaned children are admitted by the backend); archived, needs_you, and rooms show all rows.
  const rootsOnly = (read: CatalogRead) => kind === 'agent' && read.filter === 'all';
  const list = async (read: CatalogRead, position: AgentSessionPosition): Promise<SessionPage> =>
    host.query('agent', 'list', {
      kind,
      filter: read.filter,
      rootsOnly: rootsOnly(read),
      scope: read.scope,
      position,
    });
  const after = async (read: CatalogRead, previous: SessionPage): Promise<SessionPage> => {
    const next = await list(read, {
      kind: 'after',
      cursor: previous.after!,
    });
    if (next.after === previous.after)
      throw new UiError('Conversation paging did not advance. Refresh to continue.');
    return next;
  };
  const close = (read: CatalogRead | null) => {
    if (!read) return;
    read.ready();
    clearTimeout(read.reconnectTimer);
    read.reconnectTimer = undefined;
    const stream = read.stream;
    read.stream = null;
    if (stream) void stream.close().catch(() => {});
  };
  const closeGroupWatch = () => {
    groupWatchToken = null;
    clearTimeout(groupWatchTimer);
    groupWatchTimer = undefined;
    const stream = groupStream;
    groupStream = null;
    if (stream) void stream.close().catch(() => {});
  };
  const closeGroupedStream = () => {
    groupedStreamToken = null;
    clearTimeout(groupedStreamTimer);
    groupedStreamTimer = undefined;
    const stream = groupedStream;
    groupedStream = null;
    if (stream) void stream.close().catch(() => {});
  };
  cleanup(() => {
    alive = false;
    close(current);
    current = null;
    projectRead = null;
    groupedConsumers.clear();
    closeGroupWatch();
    closeGroupedStream();
  });

  const syncGroupedSessionsStream = (forceRestart = false) => {
    if (
      !alive ||
      !enableSessionGroups ||
      !groupedSessionsActive() ||
      sessionGroups().length === 0
    ) {
      closeGroupedStream();
      groupedCatalog.replace(new Map());
      groupedSessionsError.set('');
      return;
    }
    if (!forceRestart && groupedStreamToken !== null) return;
    closeGroupedStream();
    const token = {};
    groupedStreamToken = token;
    const ownsGrouped = () => alive && groupedStreamToken === token;
    groupedSessionsError.set('');
    let delay = 250;
    let cleanEnds = 0;
    const connect = async () => {
      if (!ownsGrouped()) return;
      let opened: Subscription | null = null;
      let openedAt: number | null = null;
      let retry = true;
      try {
        // rootsOnly=false ensures explicitly grouped child conversations remain
        // visible in Group mode without relaxing ordinary Project/Time root rules.
        opened = await host.subscribe('agent', 'catalog', {
          kind: 'agent',
          filter: 'all',
          rootsOnly: false,
          scope: { kind: 'grouped' },
          position: { kind: 'start' },
        });
        if (!ownsGrouped()) {
          await opened.close();
          return;
        }
        groupedStream = opened;
        openedAt = Date.now();
        let lastRevision: string | null = null;
        while (ownsGrouped()) {
          const next = await opened.next();
          if (!ownsGrouped()) return;
          if (next === null) {
            if (cleanEnds >= MAX_CLEAN_STREAM_ENDS)
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            cleanEnds += 1;
            break;
          }
          if (lastRevision === next.revision) {
            cleanEnds = 0;
            continue;
          }
          let tail = next;
          const rows = new Map(next.sessions.map((session) => [session.id, session]));
          if (tail.after && groupedSessions().length === 0) groupedCatalog.replace(new Map(rows));
          const seenCursors = new Set<string>();
          while (tail.after && !seenCursors.has(tail.after)) {
            seenCursors.add(tail.after);
            if (tail === next) groupedCatalog.publishHead(tail);
            else groupedCatalog.publishStatus(tail);
            const pageNext: SessionPage = await host.query('agent', 'list', {
              kind: 'agent',
              filter: 'all',
              rootsOnly: false,
              scope: { kind: 'grouped' },
              position: { kind: 'after', cursor: tail.after },
            });
            if (!ownsGrouped()) return;
            if (pageNext.sessions.length === 0 || pageNext.after === tail.after) break;
            let added = 0;
            for (const session of pageNext.sessions) {
              if (!rows.has(session.id)) added += 1;
              rows.set(session.id, session);
            }
            if (added === 0) break;
            tail = pageNext;
          }
          lastRevision = next.revision;
          batch(() => {
            groupedCatalog.replace(rows, next.sessions.length);
            groupedSessionsError.set('');
          });
          cleanEnds = 0;
        }
      } catch (reason) {
        if (!ownsGrouped()) return;
        retry = isTransientConnectionFailure(reason);
        groupedSessionsError.set(
          errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
        );
      } finally {
        const stable = openedAt !== null && Date.now() - openedAt >= STREAM_STABLE_MS;
        if (opened && groupedStream === opened) groupedStream = null;
        if (opened) await opened.close().catch(() => {});
        if (retry && ownsGrouped()) {
          if (stable) delay = 250;
          groupedStreamTimer = setTimeout(() => {
            groupedStreamTimer = undefined;
            void connect();
          }, delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const watchSessionGroups = () => {
    if (!alive || !enableSessionGroups) return;
    closeGroupWatch();
    const token = {};
    groupWatchToken = token;
    const ownsWatch = () => alive && groupWatchToken === token;
    groupWatchError.set('');
    let delay = 250;
    let cleanEnds = 0;
    const connect = async () => {
      if (!ownsWatch()) return;
      let opened: GroupSubscription | null = null;
      let openedAt: number | null = null;
      let retry = true;
      try {
        opened = await host.subscribe('agent', 'watchSessionGroups', {});
        if (!ownsWatch()) {
          await opened.close();
          return;
        }
        groupStream = opened;
        openedAt = Date.now();
        let lastRevision: string | null = null;
        while (ownsWatch()) {
          const next = await opened.next();
          if (!ownsWatch()) return;
          if (next === null) {
            if (cleanEnds >= MAX_CLEAN_STREAM_ENDS)
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            cleanEnds += 1;
            break;
          }
          if (lastRevision === next.revision) {
            cleanEnds = 0;
            continue;
          }
          lastRevision = next.revision;
          batch(() => {
            sessionGroups.set(next.groups);
            sessionGroupsLoaded.set(true);
            groupWatchError.set('');
          });
          syncGroupedSessionsStream();
          cleanEnds = 0;
        }
      } catch (reason) {
        if (!ownsWatch()) return;
        retry = isTransientConnectionFailure(reason);
        groupWatchError.set(
          errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
        );
      } finally {
        const stable = openedAt !== null && Date.now() - openedAt >= STREAM_STABLE_MS;
        if (opened && groupStream === opened) groupStream = null;
        if (opened) await opened.close().catch(() => {});
        if (retry && ownsWatch()) {
          if (stable) delay = 250;
          groupWatchTimer = setTimeout(() => {
            groupWatchTimer = undefined;
            void connect();
          }, delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const restart = (clear: boolean): Promise<void> => {
    const extent = clear ? null : (current?.extent ?? null);
    const extend = !clear && (current?.extend ?? false);
    close(current);
    let ready!: () => void;
    const firstPage = new Promise<void>((resolve) => {
      ready = resolve;
    });
    const read: CatalogRead = {
      scope: scope(),
      filter: filter(),
      stream: null,
      extent,
      extend,
      ready,
    };
    current = read;
    headRevision = null;
    page = null;
    continuation = null;
    batch(() => {
      loading.set(clear || sessions().length === 0);
      error.set('');
      if (clear) {
        catalog.replace(new Map());
        hasMore.set(false);
        needsYouCount.set(0);
      }
    });
    let delay = 250;
    let needsProjects = false;
    let reconnectError = false;
    let cleanEnds = 0;
    const connect = async () => {
      if (!owns(read)) return;
      let opened: Subscription | null = null;
      let openedAt: number | null = null;
      let retry = true;
      try {
        opened = await host.subscribe('agent', 'catalog', {
          kind,
          filter: read.filter,
          rootsOnly: rootsOnly(read),
          scope: read.scope,
          position: { kind: 'start' },
        });
        if (!owns(read)) {
          await opened.close();
          return;
        }
        read.stream = opened;
        openedAt = Date.now();
        if (needsProjects) {
          needsProjects = false;
          void loadProjects(true);
        }
        for (;;) {
          const next = await opened.next();
          if (!owns(read)) return;
          if (next === null) {
            if (cleanEnds >= MAX_CLEAN_STREAM_ENDS)
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            cleanEnds += 1;
            headRevision = null;
            page = null;
            continuation = null;
            break;
          }
          if (headRevision === next.revision) {
            cleanEnds = 0;
            if (reconnectError) {
              reconnectError = false;
              error.set('');
            }
            continue;
          }
          // Reassemble the currently mounted range before replacing the snapshot.
          continuation = next;
          if (sessions().length) loading.set(false);
          let tail = next;
          const rows = new Map(next.sessions.map((session) => [session.id, session]));
          const through = read.extent;
          let boundary = through;
          let publishedHead = false;
          const publishHead = () => {
            catalog.publishHead(next);
            needsYouCount.set(next.needsYouCount);
            publishedHead = true;
          };
          if (boundary && !rows.has(boundary) && tail.after) {
            publishHead();
            const located = await list(read, { kind: 'at', cursor: boundary });
            if (!owns(read)) return;
            catalog.publishStatus(located);
            // At returns the current successor window, or the last window if
            // the old boundary was removed at the end. Do not parse its ID.
            if (!located.sessions.some((session) => session.id === boundary))
              boundary = located.sessions.at(-1)?.id ?? null;
          }
          const seenCursors = new Set<string>();
          for (;;) {
            const reached = boundary === null || rows.has(boundary);
            const extended =
              through === null
                ? tail !== next
                : boundary !== through ||
                  (rows.has(through) && tail.sessions.at(-1)?.id !== through);
            if (
              (reached && (!read.extend || extended)) ||
              !tail.after ||
              seenCursors.has(tail.after)
            )
              break;
            seenCursors.add(tail.after);
            if (!publishedHead && tail === next) {
              publishHead();
            } else if (tail !== next) {
              catalog.publishStatus(tail);
            }
            tail = await after(read, tail);
            if (!owns(read)) return;
            let added = 0;
            for (const session of tail.sessions) {
              if (!rows.has(session.id)) added += 1;
              rows.set(session.id, session);
            }
            if (added === 0) break;
          }
          headRevision = next.revision;
          page = tail;
          continuation = null;
          read.extend = false;
          const snapshot = batch(() => {
            catalog.replace(rows, next.sessions.length);
            const snapshot = sessions();
            read.extent = tail !== next ? (snapshot.at(-1)?.id ?? null) : null;
            hasMore.set(tail.after !== null);
            needsYouCount.set(next.needsYouCount);
            loading.set(false);
            error.set('');
            return snapshot;
          });
          syncMissingProjects(snapshot);
          cleanEnds = 0;
          reconnectError = false;
          read.ready();
        }
      } catch (reason) {
        if (!owns(read)) return;
        retry = isTransientConnectionFailure(reason);
        headRevision = null;
        page = null;
        continuation = null;
        reconnectError = true;
        batch(() => {
          error.set(
            errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
          );
          loading.set(false);
        });
      } finally {
        const stable = openedAt !== null && Date.now() - openedAt >= STREAM_STABLE_MS;
        if (opened && read.stream === opened) {
          read.stream = null;
          await opened.close().catch(() => {});
        }
        if (owns(read)) {
          read.ready();
          if (retry) {
            needsProjects = true;
            if (stable) delay = 250;
            read.reconnectTimer = setTimeout(() => {
              read.reconnectTimer = undefined;
              void connect();
            }, delay);
            delay = Math.min(delay * 2, 10_000);
          }
        }
      }
    };
    void connect();
    return firstPage;
  };

  const loadMore = async (): Promise<'advanced' | 'waiting' | 'complete'> => {
    const read = current;
    const original = page;
    if (!read || !owns(read) || error()) return 'complete';
    if (!original) {
      if (read.extent !== null) read.extend = true;
      return 'waiting';
    }
    if (!original.after) return 'complete';
    read.extend = true;
    if (continuation || loading()) return 'waiting';
    continuation = original;
    loading.set(true);
    try {
      const next = await after(read, original);
      if (!owns(read) || continuation !== original) return 'waiting';
      page = next;
      read.extend = false;
      const snapshot = batch(() => {
        catalog.append(next.sessions);
        const snapshot = sessions();
        read.extent = snapshot.at(-1)?.id ?? null;
        hasMore.set(next.after !== null);
        return snapshot;
      });
      syncMissingProjects(snapshot);
      return 'advanced';
    } catch (reason) {
      if (!owns(read) || continuation !== original) return 'waiting';
      error.set(errorText(reason, 'Could not update the conversation.'));
      return 'complete';
    } finally {
      if (owns(read) && continuation === original) {
        continuation = null;
        loading.set(false);
      }
    }
  };

  const loadProjects = async (clearChecked = false) => {
    if (clearChecked) checkedMissingProjects.clear();
    pendingProjectSync = false;
    const requestedMissing = missingProjectIds(sessions());
    const reading = {};
    projectRead = reading;
    projectError.set('');
    try {
      // Only an explicit revision change starts another read. Transport and
      // availability errors stay visible instead of becoming retry loops.
      for (let attempt = 0; attempt < 2; attempt += 1) {
        const items: BrowserProject[] = [];
        let cursor: ProjectCursor | null = null;
        for (;;) {
          const next: ProjectsPage = await host.query('agent', 'projects', {
            kind: 'list',
            cursor,
          } satisfies AgentProjectsRead);
          if (!alive || projectRead !== reading) return;
          if (next.kind === 'changed') break;
          if (next.kind !== 'projects') throw new UiError('Projects are unavailable.');
          if (cursor && next.revision !== cursor.revision)
            throw new UiError('The project list changed between pages. Refresh to try again.');
          if (cursor && next.next?.after === cursor.after)
            throw new UiError('Project paging did not advance. Refresh to try again.');
          items.push(...next.projects);
          cursor = next.next;
          if (cursor === null) {
            const loadedIds = new Set(items.map((project) => project.reference.id));
            for (const id of requestedMissing) {
              if (!loadedIds.has(id)) checkedMissingProjects.add(id);
            }
            for (const id of loadedIds) checkedMissingProjects.delete(id);
            projects.set(items);
            return;
          }
        }
      }
      throw new UiError('Projects changed while reading. Refresh to try again.');
    } catch (reason) {
      for (const id of requestedMissing) checkedMissingProjects.add(id);
      if (alive && projectRead === reading)
        projectError.set(errorText(reason, 'Projects are unavailable.'));
    } finally {
      if (projectRead === reading) {
        projectRead = null;
        if (alive && pendingProjectSync) {
          pendingProjectSync = false;
          syncMissingProjects(sessions());
        }
      }
    }
  };

  const acquireGroupedSessions = (): (() => void) => {
    const lease = Symbol('grouped-sessions');
    if (alive && enableSessionGroups) {
      const wasEmpty = groupedConsumers.size === 0;
      groupedConsumers.add(lease);
      if (wasEmpty) syncGroupedSessionsStream();
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      if (groupedConsumers.delete(lease) && groupedConsumers.size === 0) {
        syncGroupedSessionsStream();
      }
    };
  };
  const refresh = async () => {
    if (!alive) return;
    watchSessionGroups();
    syncGroupedSessionsStream(true);
    await Promise.all([restart(false), loadProjects(true)]);
  };
  const setScope = (next: BrowserScope) => {
    if (!alive) return;
    const previous = scope();
    if (
      previous.kind === next.kind &&
      (previous.kind === 'all' ||
        (previous.kind === 'project' &&
          next.kind === 'project' &&
          previous.projectId === next.projectId) ||
        (previous.kind === 'workspace' &&
          next.kind === 'workspace' &&
          previous.sessionId === next.sessionId))
    )
      return;
    batch(() => {
      scope.set({ ...next });
      void restart(true);
    });
  };
  const setFilter = (next: BrowserFilter) => {
    if (!alive || next === filter()) return;
    batch(() => {
      filter.set(next);
      void restart(true);
    });
  };
  void refresh();
  return {
    scope,
    filter,
    sessions,
    groupedSessions,
    needsYouCount,
    projects,
    sessionGroups,
    sessionGroupsLoaded,
    sessionGroupsError,
    hasMore,
    loading,
    error,
    projectError,
    setScope,
    setFilter,
    acquireGroupedSessions,
    loadMore,
    refresh,
  };
}
