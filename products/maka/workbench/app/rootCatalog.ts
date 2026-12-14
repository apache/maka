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

import { cleanup, computed, effect, signal } from 'nsh';
import type {
  AgentProjectCursor,
  AgentProjectsPage,
  AgentSession,
  AgentSessionFilter,
  AgentSessionPage,
  AgentSessionPosition,
} from '../../../../packages/plugin-sdk/src/index.js';
import { assembleChildren } from './botTranscriptCore';
import {
  mirrorPage,
  type MirrorProjects,
  type MirrorReply,
  type MirrorSessions,
} from '../../../../plugins/shared/makaServer';
import { mergeMountedCatalogHead, updateMountedCatalogStatus } from './catalogStatus';
import type { Output } from './host';
import { readMirror, rootClient, type RootSubscription } from './rootClient';
import {
  checkoutKey,
  checkoutPath,
  groupLogicalProjects,
  mergeCatalogHeads,
  normalizeRepositoryIdentity,
  type CatalogProject,
  type CatalogSession,
  type RootInfo,
} from './scopedRoots';
import { errorMessage, isObservationCancelled, UiError } from './text';

const PAGE_SIZE = 32;

export type RootBotState = {
  readonly sessionId: string | null;
  readonly unread: boolean;
  readonly workers: readonly CatalogSession[];
};

type Window = {
  page: { revision: string; after: string | null };
  sessions: Map<string, CatalogSession>;
  headCount: number;
};
type RootRead = {
  root: RootInfo;
  filter: AgentSessionFilter;
  mirrored: boolean;
  topologyKey: string;
  stream?: RootSubscription<AgentSessionPage>;
  botStream?: RootSubscription<Output<'agent', 'watchBotOutbox'>>;
  botTimer?: ReturnType<typeof setTimeout>;
  botSessionId?: string | null;
  botUnread?: boolean;
  botWorkerStream?: RootSubscription<AgentSessionPage>;
  botWorkerTimer?: ReturnType<typeof setTimeout>;
  botWorkerSessionId?: string | null;
  botWorkers?: CatalogSession[];
  window?: Window;
  mirrorCursor?: unknown | null;
  mirrorSyncedAt?: number;
  mirrorProjectNames?: Map<string, string>;
  cursors: Set<string>;
  extending?: Window;
  superseded?: Window;
  catalogError?: unknown;
  projectError?: unknown;
  projects?: CatalogProject[];
};

const listInput = (
  filter: AgentSessionFilter,
  position: AgentSessionPosition = { kind: 'start' },
) => ({
  kind: 'agent' as const,
  filter,
  rootsOnly: filter === 'all',
  scope: { kind: 'all' as const },
  position,
});

export function createRootCatalog(
  active: () => boolean,
  roots: () => readonly RootInfo[],
  checkConnections: () => void,
) {
  const filter = signal<AgentSessionFilter>('all');
  const computerFilter = signal<string | null>(null);
  const extent = signal(PAGE_SIZE);
  const change = signal(0);
  const restart = signal(0);
  const sources = new Map<string, RootRead>();
  const identities = new Map<string, string | null>();
  const inFlight = new Set<string>();
  let alive = true;
  const publish = () => change.set(change() + 1);
  const owns = (read: RootRead) => alive && sources.get(read.root.rootId) === read;
  const close = (stream?: { close(): Promise<void> }) =>
    stream?.close().catch((reason) => console.warn('Could not close Root catalog:', reason));
  const stopBotWorkers = (read: RootRead) => {
    clearTimeout(read.botWorkerTimer);
    read.botWorkerTimer = undefined;
    read.botWorkerSessionId = null;
    const workerStream = read.botWorkerStream;
    read.botWorkerStream = undefined;
    void close(workerStream);
  };
  const stopBot = (read: RootRead) => {
    clearTimeout(read.botTimer);
    read.botTimer = undefined;
    const botStream = read.botStream;
    read.botStream = undefined;
    void close(botStream);
    stopBotWorkers(read);
  };
  cleanup(() => {
    alive = false;
    for (const read of sources.values()) {
      void close(read.stream);
      stopBot(read);
    }
    sources.clear();
  });

  const loadProjects = async (read: RootRead) => {
    const root = rootClient(read.root.rootId);
    try {
      const projects: CatalogProject[] = [];
      let cursor: AgentProjectCursor | null = null;
      do {
        const page: AgentProjectsPage = await root.query('agent', 'projects', {
          kind: 'list' as const,
          cursor,
        });
        if (!owns(read)) return;
        if (page.kind !== 'projects') throw new UiError('Projects are unavailable.');
        if (page.next && page.next.after === cursor?.after)
          throw new UiError('Conversation paging did not advance. Refresh to continue.');
        projects.push(...page.projects);
        cursor = page.next ?? null;
      } while (cursor !== null);
      read.projects = projects;
    } catch (reason) {
      if (!owns(read)) return;
      read.projectError = reason;
    }
    publish();
  };

  const toMirroredSessions = (
    read: RootRead,
    items: MirrorSessions['sessions'],
    offset: number,
  ): CatalogSession[] => {
    const baseTime = read.mirrorSyncedAt ?? 0;
    const projectNames = read.mirrorProjectNames ?? new Map<string, string>();
    return items
      .filter((item) => item.kind === 'agent')
      .map((item, index) => ({
        id: item.sessionId,
        kind: item.kind,
        title: item.title,
        updatedAt: Math.max(0, baseTime - offset - index),
        pinned: false,
        activity: 'idle' as const,
        workspace: {
          path: (item.projectId ? projectNames.get(item.projectId) : undefined) ?? read.root.name,
          projectId: item.projectId,
          worktree: null,
        },
      }));
  };

  const loadMirrored = async (
    read: RootRead,
    readProjects: () => Promise<MirrorReply> = () => readMirror({ kind: 'projects' }),
  ) => {
    try {
      const projectsReply = await readProjects();
      if (!owns(read)) return;
      const projectNames = new Map<string, string>();
      const mirroredProjects: CatalogProject[] = [];
      if (projectsReply.kind === 'ready') {
        const value = projectsReply.value as MirrorProjects;
        for (const group of value.projects) {
          for (const checkout of group.checkouts) {
            if (checkout.rootId !== read.root.rootId) continue;
            projectNames.set(checkout.projectId, checkout.name);
            mirroredProjects.push({
              reference: { id: checkout.projectId },
              name: checkout.name,
              path: checkout.name,
              available: true,
              archived: false,
            });
            identities.set(
              checkoutKey(read.root.rootId, checkout.name),
              checkout.repoIdentity ?? null,
            );
          }
        }
      }
      read.mirrorProjectNames = projectNames;
      read.projects = mirroredProjects;

      let result = await mirrorPage(readMirror, {
        kind: 'sessions',
        rootId: read.root.rootId,
      });
      if (!owns(read)) return;
      if (result.reply.kind === 'changed') {
        result = await mirrorPage(readMirror, {
          kind: 'sessions',
          rootId: read.root.rootId,
        });
        if (!owns(read)) return;
      }
      if (result.reply.kind !== 'ready') {
        read.window = {
          page: { revision: 'mirror', after: null },
          sessions: new Map(),
          headCount: 0,
        };
        publish();
        return;
      }
      const value = result.reply.value as MirrorSessions;
      const coverage = value.coverage.find((item) => item.rootId === read.root.rootId);
      read.mirrorSyncedAt = coverage?.lastSyncedAtMs ?? Date.now();
      read.mirrorCursor = value.nextCursor;
      const sessions = toMirroredSessions(read, value.sessions, 0);
      read.window = {
        page: { revision: 'mirror', after: value.nextCursor != null ? 'mirror' : null },
        sessions: new Map(sessions.map((session) => [session.id, session])),
        headCount: sessions.length,
      };
      read.catalogError = undefined;
    } catch (reason) {
      if (owns(read)) read.catalogError = reason;
    }
    if (owns(read)) publish();
  };

  const watch = async (read: RootRead) => {
    try {
      for (let reconnects = 0; owns(read); ) {
        let stream: RootSubscription<AgentSessionPage> | undefined;
        try {
          stream = await rootClient(read.root.rootId).subscribe('catalog', listInput(read.filter));
          if (!owns(read)) {
            await close(stream);
            return;
          }
          read.stream = stream;
          while (owns(read)) {
            const page = await stream.next();
            if (!owns(read)) return;
            if (page === null) {
              if (reconnects < 5) {
                reconnects += 1;
                if (reconnects > 1)
                  await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
                break;
              }
              throw new UiError('Conversation updates ended. Refresh to reconnect.');
            }
            reconnects = 0;
            if (read.window?.page.revision === page.revision) continue;
            if (read.window) read.superseded = read.window;
            // Assemble the currently visible page range on this single revision before replacing
            // the mounted window, re-checking the live window count after every await so an
            // in-flight extension on the previous revision cannot cause a shrink on swap.
            const targetCount = () =>
              read.window ? Math.min(extent(), read.window.sessions.size) : page.sessions.length;
            let tail = page;
            const rows = new Map(page.sessions.map((session) => [session.id, session]));
            const seenCursors = new Set<string>();
            let conflicted = false;
            while (rows.size < targetCount() && tail.after) {
              // A racing Host commit can reject the continuation without invalidating the
              // head page (new sessions, renames, ordering) or status already received.
              if (read.window) {
                const updated =
                  tail === page
                    ? mergeMountedCatalogHead(
                        read.window.sessions,
                        tail.sessions,
                        read.window.headCount,
                      )
                    : updateMountedCatalogStatus(read.window.sessions, tail.sessions);
                if (tail === page) read.window.headCount = tail.sessions.length;
                if (updated) publish();
              }
              const cursor = tail.after;
              try {
                const next = await rootClient(read.root.rootId).query(
                  'agent',
                  'list',
                  listInput(read.filter, { kind: 'after', revision: page.revision, cursor }),
                );
                if (!owns(read)) return;
                if (next.revision !== page.revision) {
                  conflicted = true;
                  break;
                }
                if (
                  next.sessions.length === 0 ||
                  next.after === cursor ||
                  (next.after && seenCursors.has(next.after))
                ) {
                  throw new UiError('Conversation paging did not advance. Refresh to continue.');
                }
                seenCursors.add(cursor);
                tail = next;
                for (const session of next.sessions) rows.set(session.id, session);
              } catch (reason) {
                if (!owns(read)) return;
                if (errorMessage(reason).endsWith('agent_catalog_changed')) {
                  conflicted = true;
                  break;
                }
                throw reason;
              }
            }
            if (conflicted) continue;
            read.window = { page: tail, sessions: rows, headCount: page.sessions.length };
            read.catalogError = undefined;
            read.cursors = seenCursors;
            read.superseded = undefined;
            publish();
          }
        } catch (reason) {
          if (!owns(read)) return;
          if (isObservationCancelled(reason) && reconnects < 5) {
            reconnects += 1;
            if (reconnects > 1)
              await new Promise((resolve) => setTimeout(resolve, 250 * reconnects));
            continue;
          }
          throw reason;
        } finally {
          if (stream && read.stream === stream) {
            read.stream = undefined;
            await close(stream);
          }
        }
      }
    } catch (reason) {
      if (owns(read)) {
        read.catalogError = reason;
        publish();
        checkConnections();
      }
    }
  };

  const watchBotWorkers = (read: RootRead, sessionId: string) => {
    stopBotWorkers(read);
    read.botWorkerSessionId = sessionId;
    read.botWorkers = [];
    let delay = 250;
    const stillWatching = () => owns(read) && read.botWorkerSessionId === sessionId;
    const client = rootClient(read.root.rootId);
    const workerQuery = {
      kind: 'agent' as const,
      filter: 'all' as const,
      includeArchived: false,
      scope: { kind: 'children' as const, sessionId },
    };
    const connect = async () => {
      if (!stillWatching()) return;
      let stream: RootSubscription<AgentSessionPage> | undefined;
      let lastRevision: string | null = null;
      try {
        stream = await client.subscribe('catalog', {
          ...workerQuery,
          position: { kind: 'start' },
        });
        if (!stillWatching()) {
          void close(stream);
          return;
        }
        read.botWorkerStream = stream;
        for (;;) {
          const page = await stream.next();
          if (!stillWatching() || page === null) break;
          delay = 250;
          if (page.revision === lastRevision) continue;
          try {
            const rows = await assembleChildren<AgentSession, AgentSessionPage>(
              page,
              (previous) => {
                if (!stillWatching()) {
                  return Promise.resolve({ ...previous, sessions: [], after: null });
                }
                return client.query('agent', 'list', {
                  ...workerQuery,
                  position: {
                    kind: 'after',
                    revision: previous.revision,
                    cursor: previous.after!,
                  },
                });
              },
            );
            if (!stillWatching()) break;
            lastRevision = page.revision;
            read.botWorkers = rows;
            publish();
          } catch {
            // The catalog moved or a page read failed; keep the previous worker list until the next push.
          }
        }
      } catch {
        // Reconnect with bounded backoff while this Root remains active.
      } finally {
        if (stream && read.botWorkerStream === stream) {
          read.botWorkerStream = undefined;
        }
        await close(stream);
        if (stillWatching()) {
          read.botWorkerTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const watchBot = (read: RootRead) => {
    let delay = 250;
    const connect = async () => {
      if (!owns(read)) return;
      let stream: RootSubscription<Output<'agent', 'watchBotOutbox'>> | undefined;
      try {
        stream = await rootClient(read.root.rootId).subscribe('watchBotOutbox', { limit: 0 });
        if (!owns(read)) {
          void close(stream);
          return;
        }
        read.botStream = stream;
        for (;;) {
          const frame = await stream.next();
          if (!owns(read) || frame === null) break;
          delay = 250;
          const nextBotId = frame.isBot ? (frame.sessionId ?? null) : null;
          const nextUnread = Boolean(frame.isBot && nextBotId && frame.through > frame.readThrough);
          const idChanged = read.botSessionId !== nextBotId;
          const unreadChanged = read.botUnread !== nextUnread;
          read.botSessionId = nextBotId;
          read.botUnread = nextUnread;
          if (idChanged) {
            if (nextBotId) watchBotWorkers(read, nextBotId);
            else {
              stopBotWorkers(read);
              read.botWorkers = [];
            }
          }
          if (idChanged || unreadChanged) publish();
        }
      } catch {
        // Reconnect with bounded backoff while this Root remains active.
      } finally {
        if (stream && read.botStream === stream) {
          read.botStream = undefined;
        }
        await close(stream);
        if (owns(read)) {
          read.botTimer = setTimeout(() => void connect(), delay);
          delay = Math.min(delay * 2, 10_000);
        }
      }
    };
    void connect();
  };

  const stopRead = (read: RootRead) => {
    const stream = read.stream;
    read.stream = undefined;
    void close(stream);
    stopBot(read);
  };

  effect(() => {
    const version = restart();
    const isActive = active();
    const allRoots = isActive ? roots() : [];
    const connected = allRoots.filter((root) => root.connected && root.endpoints.includes('agent'));
    const currentFilter = filter();
    const mirrored =
      currentFilter === 'all'
        ? allRoots.filter(
            (root) => !root.connected && root.mirrored && root.state !== 'reconnecting',
          )
        : [];
    const desired = new Map<string, { key: string; root: RootInfo; mirrored: boolean }>();
    for (const root of connected) {
      desired.set(root.rootId, {
        key: JSON.stringify([version, currentFilter, false, root.admission ?? '', root.endpoints]),
        root,
        mirrored: false,
      });
    }
    for (const root of mirrored) {
      desired.set(root.rootId, {
        key: JSON.stringify([version, currentFilter, true]),
        root,
        mirrored: true,
      });
    }
    let changed = false;
    for (const [rootId, existing] of [...sources.entries()]) {
      const next = desired.get(rootId);
      if (!next || next.key !== existing.topologyKey) {
        sources.delete(rootId);
        stopRead(existing);
        changed = true;
      } else {
        existing.root = next.root;
      }
    }
    let batchProjects: Promise<MirrorReply> | null = null;
    const readBatchProjects = () => (batchProjects ??= readMirror({ kind: 'projects' }));
    for (const [rootId, entry] of desired) {
      if (sources.has(rootId)) continue;
      const read: RootRead = {
        root: entry.root,
        filter: currentFilter,
        mirrored: entry.mirrored,
        topologyKey: entry.key,
        cursors: new Set(),
      };
      sources.set(rootId, read);
      if (entry.mirrored) {
        void loadMirrored(read, readBatchProjects);
      } else {
        void watch(read);
        watchBot(read);
        if (currentFilter === 'all') void loadProjects(read);
      }
      changed = true;
    }
    if (changed) change.update((value) => value + 1);
  });

  const extend = async (read: RootRead) => {
    const previous = read.window;
    if (!previous?.page.after || read.extending === previous || read.superseded === previous)
      return;
    read.extending = previous;
    const current = () => owns(read) && read.window === previous;
    if (read.mirrored) {
      try {
        const { reply, restarted } = await mirrorPage(readMirror, {
          kind: 'sessions',
          rootId: read.root.rootId,
          cursor: read.mirrorCursor ?? undefined,
        });
        if (!current()) return;
        if (reply.kind !== 'ready') {
          read.mirrorCursor = null;
          read.window = {
            page: { revision: 'mirror', after: null },
            sessions: previous.sessions,
            headCount: previous.headCount,
          };
          return;
        }
        const value = reply.value as MirrorSessions;
        read.mirrorCursor = value.nextCursor;
        const sessions = restarted ? new Map<string, CatalogSession>() : previous.sessions;
        for (const session of toMirroredSessions(read, value.sessions, sessions.size))
          sessions.set(session.id, session);
        read.window = {
          page: { revision: 'mirror', after: value.nextCursor != null ? 'mirror' : null },
          sessions,
          headCount: restarted ? sessions.size : previous.headCount,
        };
      } catch (reason) {
        if (current()) read.catalogError = reason;
      } finally {
        if (read.extending === previous) read.extending = undefined;
        if (owns(read)) publish();
      }
      return;
    }
    const { after: cursor, revision } = previous.page;
    try {
      const next = await rootClient(read.root.rootId).query(
        'agent',
        'list',
        listInput(read.filter, { kind: 'after', revision, cursor }),
      );
      if (!current() || read.superseded === previous) return;
      if (next.revision !== revision) {
        read.superseded = previous;
        return;
      }
      if (
        next.sessions.length === 0 ||
        next.after === cursor ||
        (next.after && read.cursors.has(next.after))
      )
        throw new UiError('Conversation paging did not advance. Refresh to continue.');
      read.cursors.add(cursor);
      for (const session of next.sessions) {
        if (!previous.sessions.has(session.id)) previous.sessions.set(session.id, session);
      }
      read.window = { page: next, sessions: previous.sessions, headCount: previous.headCount };
    } catch (reason) {
      if (!current()) return;
      if (errorMessage(reason).endsWith('agent_catalog_changed')) read.superseded = previous;
      else read.catalogError = reason;
    } finally {
      if (read.extending === previous) read.extending = undefined;
      if (owns(read)) publish();
    }
  };

  const merged = computed(() => {
    change();
    const scopedRoot = computerFilter();
    const activeSources = [...sources.values()].filter(
      (read) => scopedRoot === null || read.root.rootId === scopedRoot,
    );
    const loading = activeSources.some((read) => !read.window && !read.catalogError);
    const currentFilter = filter();
    const ready = activeSources.flatMap(({ root, window, catalogError, botSessionId }) =>
      window
        ? [
            {
              rootId: root.rootId,
              sessions:
                currentFilter === 'all' && botSessionId
                  ? [...window.sessions.values()].filter(
                      (session) =>
                        session.id !== botSessionId &&
                        session.parentSessionId !== botSessionId &&
                        !session.ancestorIds?.includes(botSessionId),
                    )
                  : [...window.sessions.values()],
              after: catalogError ? null : window.page.after,
            },
          ]
        : [],
    );
    return loading
      ? { rows: [], waitingFor: null, hasMore: false, loading }
      : { ...mergeCatalogHeads(ready, extent()), loading };
  });
  effect(() => {
    const rootId = merged().waitingFor;
    if (rootId !== null) {
      const read = sources.get(rootId);
      if (read) void extend(read);
    }
  });

  function identifyCheckouts() {
    if (!alive || !active() || filter() !== 'all') return;
    for (const { ref, session } of merged().rows) {
      const read = sources.get(ref.rootId);
      if (read?.mirrored) continue;
      const rawPath = checkoutPath(session);
      const projectPath =
        session.workspace.projectId != null
          ? (read?.projects?.find((project) => project.reference.id === session.workspace.projectId)
              ?.path ?? null)
          : null;
      const projectKey = projectPath !== null ? checkoutKey(ref.rootId, projectPath) : null;
      const key = checkoutKey(ref.rootId, rawPath);
      if (
        identities.has(key) ||
        inFlight.has(key) ||
        (projectKey !== null &&
          projectKey !== key &&
          (identities.get(projectKey) != null || inFlight.has(projectKey)))
      ) {
        continue;
      }
      inFlight.add(key);
      void rootClient(ref.rootId)
        .query('agent', 'gitRevisions', { sessionId: ref.sessionId })
        .then((result) => {
          const origin = result?.remotes.find(({ remote }) => remote === 'origin');
          const remote = origin ?? (result?.remotes.length === 1 ? result.remotes[0] : undefined);
          if (!alive) return;
          const identity = remote ? normalizeRepositoryIdentity(remote) : null;
          identities.set(key, identity);
          if (projectKey !== null && identity !== null) identities.set(projectKey, identity);
          for (const { path } of result?.worktrees ?? [])
            identities.set(checkoutKey(ref.rootId, path), identity);
        })
        .catch((reason) => {
          if (!alive) return;
          // Keep the checkout usable if its repository is unavailable on its Host.
          console.warn('Could not read checkout repository:', reason);
          identities.set(key, null);
        })
        .finally(() => {
          inFlight.delete(key);
          if (alive) publish();
        });
    }
  }
  effect(identifyCheckouts);

  const botStates = computed<ReadonlyMap<string, RootBotState>>(() => {
    change();
    const map = new Map<string, RootBotState>();
    for (const [rootId, read] of sources) {
      if (read.mirrored) continue;
      map.set(rootId, {
        sessionId: read.botSessionId ?? null,
        unread: Boolean(read.botUnread),
        workers: read.botWorkers ?? [],
      });
    }
    return map;
  });

  return {
    filter,
    merged,
    botStates,
    groups: computed(() => {
      change();
      if (filter() !== 'all') return [];
      const projects = new Map(
        [...sources].map(([rootId, read]) => [rootId, read.projects ?? []] as const),
      );
      return groupLogicalProjects(merged().rows, projects, identities);
    }),
    errors: computed(() => {
      change();
      return [...sources.values()].flatMap(({ root, catalogError, projectError }) =>
        [catalogError, projectError]
          .filter((reason) => reason !== undefined)
          .map((reason) => ({ root, reason })),
      );
    }),
    setFilter(next: AgentSessionFilter) {
      if (next !== filter()) {
        extent.set(PAGE_SIZE);
        filter.set(next);
      }
    },
    setComputerFilter(next: string | null) {
      if (next !== computerFilter()) {
        extent.set(PAGE_SIZE);
        computerFilter.set(next);
      }
    },
    more() {
      if (merged().hasMore && merged().waitingFor === null) extent.set(extent() + PAGE_SIZE);
    },
    repoIdentity(rootId: string, path: string): string | null {
      change();
      return identities.get(checkoutKey(rootId, path)) ?? null;
    },
    refresh() {
      identities.clear();
      restart.set(restart() + 1);
    },
  };
}

export type RootCatalog = ReturnType<typeof createRootCatalog>;
