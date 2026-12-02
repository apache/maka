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
  AgentProject,
  AgentProjectCursor,
  AgentProjectsPage,
  AgentSession,
  AgentSessionFilter,
  AgentSessionPage,
  AgentSessionPosition,
} from '../../../../packages/plugin-sdk/src/index.js';
import { rootClient, type RootSubscription } from './rootClient';
import {
  checkoutKey,
  checkoutPath,
  groupLogicalProjects,
  mergeCatalogHeads,
  normalizeRepositoryIdentity,
  type RootInfo,
} from './scopedRoots';
import { errorMessage, UiError } from './text';

const PAGE_SIZE = 32;
type Window = { page: AgentSessionPage; sessions: AgentSession[] };
type RootRead = {
  root: RootInfo;
  filter: AgentSessionFilter;
  stream?: RootSubscription<AgentSessionPage>;
  window?: Window;
  cursors: Set<string>;
  extending?: Window;
  superseded?: Window;
  catalogError?: unknown;
  projectError?: unknown;
  projects?: AgentProject[];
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
  const extent = signal(PAGE_SIZE);
  const change = signal(0);
  const restart = signal(0);
  const sources = new Map<string, RootRead>();
  const identities = new Map<string, string | null>();
  const inFlight = new Set<string>();
  let alive = true;
  const publish = () => change.set(change() + 1);
  const owns = (read: RootRead) => alive && sources.get(read.root.rootId) === read;
  const close = (stream?: RootSubscription<AgentSessionPage>) =>
    stream?.close().catch((reason) => console.warn('Could not close Root catalog:', reason));
  cleanup(() => {
    alive = false;
    for (const read of sources.values()) void close(read.stream);
    sources.clear();
  });

  const loadProjects = async (read: RootRead) => {
    const root = rootClient(read.root.rootId);
    try {
      const projects: AgentProject[] = [];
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

  const watch = async (read: RootRead) => {
    try {
      const stream = await rootClient(read.root.rootId).subscribe(
        'catalog',
        listInput(read.filter),
      );
      if (!owns(read)) {
        await close(stream);
        return;
      }
      read.stream = stream;
      while (owns(read)) {
        const page = await stream.next();
        if (!owns(read)) return;
        if (page === null) throw new UiError('Conversation updates ended. Refresh to reconnect.');
        if (read.window?.page.revision === page.revision) continue;
        read.window = { page, sessions: page.sessions };
        read.catalogError = undefined;
        read.cursors.clear();
        publish();
      }
    } catch (reason) {
      if (owns(read)) {
        read.catalogError = reason;
        publish();
        checkConnections();
      }
    } finally {
      const stream = read.stream;
      read.stream = undefined;
      await close(stream);
    }
  };

  const clear = () => {
    for (const read of sources.values()) {
      const stream = read.stream;
      read.stream = undefined;
      void close(stream);
    }
    sources.clear();
  };

  effect(() => {
    const connected = active()
      ? roots().filter((root) => root.connected && root.endpoints.includes('agent'))
      : [];
    const currentFilter = filter();
    restart();
    clear();
    for (const root of connected) {
      const read: RootRead = { root, filter: currentFilter, cursors: new Set() };
      sources.set(root.rootId, read);
      void watch(read);
      if (currentFilter === 'all') void loadProjects(read);
    }
    change.update((value) => value + 1);
  });

  const extend = async (read: RootRead) => {
    const previous = read.window;
    if (!previous?.page.after || read.extending === previous || read.superseded === previous)
      return;
    const { after: cursor, revision } = previous.page;
    read.extending = previous;
    const current = () => owns(read) && read.window === previous;
    try {
      const next = await rootClient(read.root.rootId).query(
        'agent',
        'list',
        listInput(read.filter, { kind: 'after', revision, cursor }),
      );
      if (!current()) return;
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
      read.window = { page: next, sessions: [...previous.sessions, ...next.sessions] };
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
    const loading = [...sources.values()].some((read) => !read.window && !read.catalogError);
    const ready = [...sources.values()].flatMap(({ root, window, catalogError }) =>
      window
        ? [
            {
              rootId: root.rootId,
              sessions: window.sessions,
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
      const key = checkoutKey(ref.rootId, checkoutPath(session));
      if (identities.has(key) || inFlight.has(key)) continue;
      inFlight.add(key);
      void rootClient(ref.rootId)
        .query('agent', 'gitRevisions', { sessionId: ref.sessionId })
        .then((result) => {
          const origin = result?.remotes.find(({ remote }) => remote === 'origin');
          const remote = origin ?? (result?.remotes.length === 1 ? result.remotes[0] : undefined);
          if (!alive) return;
          const identity = remote ? normalizeRepositoryIdentity(remote) : null;
          identities.set(key, identity);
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

  return {
    filter,
    merged,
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
    more() {
      if (merged().hasMore && merged().waitingFor === null) extent.set(extent() + PAGE_SIZE);
    },
    refresh() {
      identities.clear();
      restart.set(restart() + 1);
    },
  };
}

export type RootCatalog = ReturnType<typeof createRootCatalog>;
