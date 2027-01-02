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

import { createText, errorText, isObservationCancelled, UiError } from './text';
import { batch, cleanup, computed, platform, signal } from 'nsh';
import {
  applyOptimisticMarkRead,
  type AuthoritativeSessionOptions,
  mergeMountedCatalogHead,
  type OptimisticMarkRead,
  resolveAuthoritativeCatalogRow,
  shouldApplyAuthoritativeSession,
  updateMountedCatalogStatus,
} from '../catalogStatus';
import type { Host } from './host';
import { workForRoot } from './bakaWorkbench';
import { hiddenBakaWorker } from '../sessionNesting';
import type {
  SessionGroup,
  SessionGroupsView,
} from '../../../products/maka/workbench/app/sessionGroups';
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
} from '../../../packages/plugin-sdk/src/index.js';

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
  applySession?(session: BrowserSession, options?: AuthoritativeSessionOptions): void;
  beginOptimisticMarkRead?(sessionId: string, target: OptimisticMarkRead): () => void;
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
  // Local read intent: the last published row and one requested next page.
  extent: string | null;
  extend: boolean;
  ready(): void;
};

function mountedCatalog() {
  const mounted = signal(new Map<string, BrowserSession>(), { equals: false });
  const optimistic = signal(
    new Map<string, Array<{ token: symbol; target: OptimisticMarkRead }>>(),
    { equals: false },
  );
  const authoritative = new Map<string, BrowserSession>();
  let headCount = 0;
  const reconcile = (session: BrowserSession): BrowserSession => {
    const auth = authoritative.get(session.id);
    if (!auth) return session;
    const { row, superseded } = resolveAuthoritativeCatalogRow(session, auth);
    if (superseded) authoritative.delete(session.id);
    return row;
  };
  const reconcileList = (list: readonly BrowserSession[]): readonly BrowserSession[] =>
    authoritative.size === 0 ? list : list.map(reconcile);
  return {
    sessions: computed(() => {
      const rows = mounted();
      const pending = optimistic();
      if (pending.size === 0) return [...rows.values()];
      const projected: BrowserSession[] = [];
      for (const row of rows.values()) {
        const latest = pending.get(row.id)?.at(-1);
        projected.push(latest ? applyOptimisticMarkRead(row, latest.target) : row);
      }
      return projected;
    }),
    replace(rows: Map<string, BrowserSession>, nextHeadCount = rows.size) {
      if (authoritative.size > 0) {
        for (const [id, session] of rows) {
          const reconciled = reconcile(session);
          if (reconciled !== session) rows.set(id, reconciled);
        }
        for (const id of [...authoritative.keys()]) {
          if (!rows.has(id)) authoritative.delete(id);
        }
      }
      headCount = nextHeadCount;
      mounted.set(rows);
    },
    append(incoming: readonly BrowserSession[]) {
      const rows = mounted();
      for (const row of incoming) rows.set(row.id, reconcile(row));
      mounted.set(rows);
    },
    publishHead(page: SessionPage) {
      const rows = mounted();
      const updated = mergeMountedCatalogHead(rows, reconcileList(page.sessions), headCount);
      headCount = page.sessions.length;
      if (updated) mounted.set(rows);
    },
    publishStatus(page: SessionPage) {
      const rows = mounted();
      if (updateMountedCatalogStatus(rows, reconcileList(page.sessions))) mounted.set(rows);
    },
    applySession(session: BrowserSession, options?: AuthoritativeSessionOptions) {
      const rows = mounted();
      const existing = rows.get(session.id);
      if (!existing || !shouldApplyAuthoritativeSession(existing, session, options)) return;
      const previous = authoritative.get(session.id);
      if (!previous || shouldApplyAuthoritativeSession(previous, session, options)) {
        authoritative.set(session.id, session);
      }
      if (updateMountedCatalogStatus(rows, [session])) mounted.set(rows);
    },
    beginOptimisticMarkRead(sessionId: string, target: OptimisticMarkRead): () => void {
      const token = Symbol('optimistic-mark-read');
      const map = optimistic();
      const list = map.get(sessionId);
      if (list) list.push({ token, target });
      else map.set(sessionId, [{ token, target }]);
      optimistic.set(map);
      let released = false;
      return () => {
        if (released) return;
        released = true;
        const current = optimistic();
        const entries = current.get(sessionId);
        if (!entries) return;
        const next = entries.filter((entry) => entry.token !== token);
        if (next.length > 0) current.set(sessionId, next);
        else current.delete(sessionId);
        optimistic.set(current);
      };
    },
  };
}

// One mounted read projection serves the workspace browser and session picker.
// Host revisions own paging; these snapshots grant no mutation authority.
export function createBrowsing(
  host: Host,
  kind: AgentSessionKind = 'agent',
  options?: { sessionGroups?: boolean; onRevision?(): void },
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
  let groupStream: GroupSubscription | null = null;
  const groupedConsumers = new Set<symbol>();
  const groupedSessionsActive = () => groupedConsumers.size > 0;
  let groupedStreamToken: object | null = null;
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
    const stream = read.stream;
    read.stream = null;
    if (stream) void stream.close().catch(() => {});
  };
  const closeGroupWatch = () => {
    groupWatchToken = null;
    const stream = groupStream;
    groupStream = null;
    if (stream) void stream.close().catch(() => {});
  };
  const closeGroupedStream = () => {
    groupedStreamToken = null;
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
    void (async () => {
      for (let reconnects = 0; ownsGrouped(); ) {
        let opened: Subscription | null = null;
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
          let lastRevision: string | null = null;
          for (;;) {
            const next = await opened.next();
            if (!ownsGrouped()) return;
            if (next === null) {
              if (reconnects < 5) {
                reconnects += 1;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (lastRevision === next.revision) continue;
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
          }
        } catch (reason) {
          if (!ownsGrouped()) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          groupedSessionsError.set(
            errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
          );
          return;
        } finally {
          if (opened) {
            if (groupedStream === opened) groupedStream = null;
            void opened.close().catch(() => {});
          }
        }
      }
    })();
  };

  const watchSessionGroups = () => {
    if (!alive || !enableSessionGroups) return;
    closeGroupWatch();
    const token = {};
    groupWatchToken = token;
    groupWatchError.set('');
    void (async () => {
      for (let reconnects = 0; alive && groupWatchToken === token; ) {
        let opened: GroupSubscription | null = null;
        try {
          opened = await host.subscribe('agent', 'watchSessionGroups', {});
          if (!alive || groupWatchToken !== token) {
            await opened.close();
            return;
          }
          groupStream = opened;
          let lastRevision: string | null = null;
          for (;;) {
            const next = await opened.next();
            if (!alive || groupWatchToken !== token) return;
            if (next === null) {
              if (reconnects < 5) {
                reconnects += 1;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (lastRevision === next.revision) continue;
            lastRevision = next.revision;
            batch(() => {
              sessionGroups.set(next.groups);
              sessionGroupsLoaded.set(true);
              groupWatchError.set('');
            });
            syncGroupedSessionsStream();
          }
        } catch (reason) {
          if (!alive || groupWatchToken !== token) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          groupWatchError.set(
            errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
          );
          return;
        } finally {
          if (opened) {
            if (groupStream === opened) groupStream = null;
            void opened.close().catch(() => {});
          }
        }
      }
    })();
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
    void (async () => {
      for (let reconnects = 0; owns(read); ) {
        let opened: Subscription | null = null;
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
          if (reconnects > 0) void loadProjects(true);
          for (;;) {
            const next = await opened.next();
            if (!owns(read)) return;
            if (next === null) {
              if (reconnects < 5) {
                reconnects += 1;
                headRevision = null;
                page = null;
                continuation = null;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (headRevision === next.revision) continue;
            options?.onRevision?.();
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
            read.ready();
          }
        } catch (reason) {
          if (!owns(read)) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            headRevision = null;
            page = null;
            continuation = null;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          throw reason;
        } finally {
          if (opened && read.stream === opened) {
            read.stream = null;
            await opened.close().catch(() => {});
          }
        }
      }
    })()
      .catch((reason) => {
        if (!owns(read)) return;
        headRevision = null;
        page = null;
        continuation = null;
        batch(() => {
          error.set(
            errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
          );
          loading.set(false);
        });
      })
      .finally(() => close(read));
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
  const applySession = (session: BrowserSession, options?: AuthoritativeSessionOptions) => {
    if (!alive) return;
    batch(() => {
      catalog.applySession(session, options);
      groupedCatalog.applySession(session, options);
    });
  };
  const beginOptimisticMarkRead = (sessionId: string, target: OptimisticMarkRead): (() => void) => {
    if (!alive) return () => {};
    let rollbackMain!: () => void;
    let rollbackGrouped!: () => void;
    batch(() => {
      rollbackMain = catalog.beginOptimisticMarkRead(sessionId, target);
      rollbackGrouped = groupedCatalog.beginOptimisticMarkRead(sessionId, target);
    });
    return () => {
      batch(() => {
        rollbackMain();
        rollbackGrouped();
      });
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
  const desktop = kind === 'agent' && platform.os !== 'web' && platform.idiom !== 'terminal';
  const work = computed(() =>
    desktop && filter() === 'all' ? workForRoot(host.rootId) : undefined,
  );
  const chats = (rows: () => BrowserSession[]) =>
    computed(() => {
      const snapshot = work();
      if (!snapshot) return rows();
      return rows().filter(
        (row) => !hiddenBakaWorker(row, snapshot.sessionId, snapshot.native.has(row.id)),
      );
    });
  void refresh();
  return {
    scope,
    filter,
    sessions: chats(sessions),
    groupedSessions: chats(groupedSessions),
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
    applySession,
    beginOptimisticMarkRead,
  };
}
