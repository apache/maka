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

import { createText, errorText, errorMessage, isObservationCancelled, UiError } from './text';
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
export type BrowserSession = AgentSession;
export type BrowserProject = AgentProject;
export type BrowserSessionGroup = SessionGroup;
export type BrowserWorkspace = AgentWorkspaceSelection;

export type Browsing = {
  scope(): BrowserScope;
  filter(): AgentSessionFilter;
  sessions(): BrowserSession[];
  groupedSessions(): BrowserSession[];
  needsYouCount(): number;
  projects(): BrowserProject[];
  sessionGroups(): BrowserSessionGroup[];
  sessionGroupsLoaded(): boolean;
  sessionGroupsError(): string;
  hasMore(): boolean;
  loading(): boolean;
  waitingForRevision(): boolean;
  error(): string;
  projectError(): string;
  setScope(scope: BrowserScope): void;
  setFilter(filter: AgentSessionFilter): void;
  setGroupedSessionsActive(active: boolean): void;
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
  filter: AgentSessionFilter;
  stream: Subscription | null;
  // Local read intent: the last published row and one requested next page.
  extent: string | null;
  extend: boolean;
  ready(): void;
};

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
  const filter = signal<AgentSessionFilter>('all');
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
  const waitingForRevision = signal(false);
  const error = createText();
  const projectError = createText();
  const groupWatchError = createText();
  const groupedSessionsError = createText();
  const sessionGroupsError = () => groupWatchError() || groupedSessionsError();
  let alive = true;
  let current: CatalogRead | null = null;
  let page: SessionPage | null = null;
  let continuation: SessionPage | null = null;
  let projectRead: object | null = null;
  let groupWatchToken: object | null = null;
  let groupStream: GroupSubscription | null = null;
  let groupedSessionsActive = false;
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
  const sameRevision = (next: SessionPage, revision: string) => {
    if (next.revision !== revision) throw new Error('agent_catalog_changed');
  };
  const after = async (read: CatalogRead, previous: SessionPage): Promise<SessionPage> => {
    const next = await list(read, {
      kind: 'after',
      revision: previous.revision,
      cursor: previous.after!,
    });
    sameRevision(next, previous.revision);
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
    closeGroupWatch();
    closeGroupedStream();
  });

  const syncGroupedSessionsStream = (forceRestart = false) => {
    if (!alive || !enableSessionGroups || !groupedSessionsActive || sessionGroups().length === 0) {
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
            try {
              while (tail.after) {
                if (tail === next) groupedCatalog.publishHead(tail);
                else groupedCatalog.publishStatus(tail);
                const pageNext: SessionPage = await host.query('agent', 'list', {
                  kind: 'agent',
                  filter: 'all',
                  rootsOnly: false,
                  scope: { kind: 'grouped' },
                  position: { kind: 'after', revision: next.revision, cursor: tail.after },
                });
                if (!ownsGrouped()) return;
                sameRevision(pageNext, next.revision);
                if (pageNext.after === tail.after)
                  throw new UiError('Conversation paging did not advance. Refresh to continue.');
                for (const session of pageNext.sessions) rows.set(session.id, session);
                tail = pageNext;
              }
            } catch (reason) {
              if (!ownsGrouped()) return;
              // Subscription-before-read guarantees a newer window for this conflict.
              if (errorMessage(reason) === 'agent_catalog_changed') continue;
              throw reason;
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
    page = null;
    continuation = null;
    batch(() => {
      loading.set(clear || sessions().length === 0);
      waitingForRevision.set(false);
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
                page = null;
                continuation = null;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (page?.revision === next.revision) continue;
            // Preserve the requested read range, never append across revisions.
            // The old snapshot stays mounted while this revision is assembled.
            continuation = next;
            if (sessions().length) loading.set(false);
            let tail = next;
            const rows = new Map(next.sessions.map((session) => [session.id, session]));
            const through = read.extent;
            let boundary = through;
            try {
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
                sameRevision(located, next.revision);
                catalog.publishStatus(located);
                // At returns the current successor window, or the last window if
                // the old boundary was removed at the end. Do not parse its ID.
                if (!located.sessions.some((session) => session.id === boundary))
                  boundary = located.sessions.at(-1)?.id ?? null;
              }
              for (;;) {
                const reached = boundary === null || rows.has(boundary);
                const extended =
                  through === null
                    ? tail !== next
                    : boundary !== through ||
                      (rows.has(through) && tail.sessions.at(-1)?.id !== through);
                if ((reached && (!read.extend || extended)) || !tail.after) break;
                if (!publishedHead && tail === next) {
                  publishHead();
                } else if (tail !== next) {
                  catalog.publishStatus(tail);
                }
                tail = await after(read, tail);
                if (!owns(read)) return;
                for (const session of tail.sessions) rows.set(session.id, session);
              }
            } catch (reason) {
              if (!owns(read)) return;
              // Subscription-before-read guarantees a newer catalog window for
              // this conflict. Keep the gate until it arrives, without retry IO.
              if (errorMessage(reason) === 'agent_catalog_changed') continue;
              throw reason;
            }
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
              waitingForRevision.set(false);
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
        page = null;
        continuation = null;
        batch(() => {
          error.set(
            errorText(reason, 'Conversation list is temporarily unavailable. Try reconnecting.'),
          );
          loading.set(false);
          waitingForRevision.set(false);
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
      if (read.extent !== null) {
        read.extend = true;
        waitingForRevision.set(true);
      }
      return 'waiting';
    }
    if (!original.after) return 'complete';
    read.extend = true;
    if (continuation || loading()) {
      if (continuation) waitingForRevision.set(true);
      return 'waiting';
    }
    continuation = original;
    loading.set(true);
    let waitForCatalog = false;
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
      if (errorMessage(reason) === 'agent_catalog_changed') {
        waitForCatalog = true;
        waitingForRevision.set(true);
        return 'waiting';
      }
      error.set(errorText(reason, 'Could not update the conversation.'));
      return 'complete';
    } finally {
      if (owns(read) && continuation === original) {
        if (!waitForCatalog) continuation = null;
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

  const setGroupedSessionsActive = (active: boolean) => {
    if (!alive || !enableSessionGroups || groupedSessionsActive === active) return;
    groupedSessionsActive = active;
    syncGroupedSessionsStream();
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
  const setFilter = (next: AgentSessionFilter) => {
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
    waitingForRevision,
    error,
    projectError,
    setScope,
    setFilter,
    setGroupedSessionsActive,
    loadMore,
    refresh,
  };
}
