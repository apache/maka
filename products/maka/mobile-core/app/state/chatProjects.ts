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

import { batch, cleanup, computed, effect, signal, untracked } from 'nsh';
import {
  checkoutKey,
  checkoutPath,
  groupLogicalProjects,
  normalizeRepositoryIdentity,
  type CatalogProject,
  type CatalogSession,
  type LogicalProjectGroup,
  type ProjectCheckout,
  type ScopedCatalogRow,
} from '../../../workbench/app/scopedRoots';
import { hasAgentEndpoint, hostQuery, type ServiceMethods } from '../bridge';
import { activeHostInfo, hostById, savedHosts, scopedHosts, selectedScopeRootId } from './hostPool';
import { hapticSelection } from './preferences';
import { isUnreadProjectSession } from './sessionCatalogCore';
import { type ScopedSession, listHostProjects, showingArchivedSessions } from './sessions';

type Revisions = ServiceMethods['agent']['gitRevisions']['output'];

async function repository(rootId: string, generation: number, sessionId: string) {
  const git = await hostQuery<Revisions>(
    'agent',
    'gitRevisions',
    { sessionId },
    rootId,
    generation,
  );
  if (!git) return null;
  const remote =
    git.remotes.find((r) => r.remote === 'origin') ??
    (git.remotes.length === 1 ? git.remotes[0] : undefined);
  const identity = remote && normalizeRepositoryIdentity(remote);
  return identity ? { identity, worktrees: git.worktrees } : null;
}

export function projectName(group: LogicalProjectGroup) {
  return group.name.split(/[\\/]/).filter(Boolean).pop() ?? group.name;
}

export function checkoutLabel({ rootId, path }: ProjectCheckout) {
  return [hostById(rootId)?.hostName, path].filter(Boolean).join(' · ');
}

function sectionTitle(group: LogicalProjectGroup, name: string) {
  if (group.checkouts.length === 1) return [name, checkoutLabel(group.checkouts[0]!)].join(' · ');
  return group.key.startsWith('repo:') ? group.key.slice('repo:'.length) : name;
}

type HostProjects = {
  generation: number;
  projects: CatalogProject[];
  registered: Map<string, string>;
  identities: Map<string, string | null>;
};

function hostResolver(rootId: string, publish: () => void) {
  let cache: HostProjects | undefined;
  let generation: number | undefined;
  let pending: ScopedCatalogRow[] = [];
  let running = false;

  const resolve = async () => {
    running = true;
    try {
      while (generation !== undefined && pending.length) {
        const requested = generation;
        const current = () => generation === requested;
        let next = cache;
        if (next?.generation !== requested) {
          let projects: (CatalogProject & { path: string })[] = [];
          try {
            projects = await listHostProjects(rootId, current);
          } catch (cause) {
            if (current()) console.warn('Could not read chat projects', cause);
          }
          if (!current()) continue;
          next = {
            generation: requested,
            projects,
            registered: new Map(projects.map((p) => [p.reference.id, p.path])),
            identities: new Map(),
          };
          if (!cache) {
            cache = next;
            publish();
          }
        }
        while (current() && pending.length) {
          const { session } = pending.pop()!;
          const raw = checkoutKey(rootId, checkoutPath(session));
          const id = session.workspace.projectId;
          const path = id == null ? undefined : next.registered.get(id);
          const project = path == null ? raw : checkoutKey(rootId, path);
          const identities = next.identities;
          if (identities.has(raw) || identities.get(project)) continue;
          let repo;
          try {
            repo = await repository(rootId, requested, session.id);
          } catch (cause) {
            if (!current()) break;
            console.warn('Could not read chat repository', cause);
          }
          if (!current()) break;
          identities.set(raw, repo?.identity ?? null);
          if (repo) {
            identities.set(project, repo.identity);
            for (const tree of repo.worktrees)
              identities.set(checkoutKey(rootId, tree.path), repo.identity);
            if (next === cache) publish();
          }
        }
        if (current() && next !== cache) {
          cache = next;
          publish();
        }
      }
    } finally {
      running = false;
    }
  };
  return {
    cache: () => cache,
    schedule(next: number | undefined, rows: ScopedCatalogRow[]) {
      generation = next;
      pending = rows.reverse();
      if (!running && pending.length && generation !== undefined) void resolve();
    },
  };
}

type ProjectChoice = { key: string; name: string } & (
  | { anchor: ScopedCatalogRow }
  | { repo: string }
);

function pendingAnchor(group: LogicalProjectGroup) {
  return group.key.startsWith('repo:') ? null : group.sessions[0]!;
}

function choiceFor(group: LogicalProjectGroup): ProjectChoice {
  const anchor = pendingAnchor(group);
  const name = projectName(group);
  return anchor ? { key: group.key, name, anchor } : { key: group.key, name, repo: group.key };
}

export type ProjectDisclosure = {
  collapsed(): boolean;
  expanded(): boolean;
  toggleGroup(): void;
  togglePreview(): void;
  limited: boolean;
};

export function createChatProjects(catalogSessions: () => ScopedSession[], unread: () => boolean) {
  const open = signal(false);
  const selection = signal<'grouped' | ProjectChoice | null>(null);
  const collapsed = signal(new Map<string, ScopedCatalogRow | null>());
  const expanded = signal(new Map<string, ScopedCatalogRow | null>());
  const disclosures = [collapsed, expanded];
  const grouped = () => selection() === 'grouped';
  const selectionKey = () => {
    const choice = selection();
    return choice === 'grouped' ? choice : choice?.key;
  };
  const enabled = computed(() => open() || selection() !== null);
  const catalogRows = (limit = Infinity, unreadOnly = false) => {
    const result: ScopedCatalogRow[] = [];
    for (const { rootId, session } of catalogSessions()) {
      if (session.kind !== 'agent' || (unreadOnly && !isUnreadProjectSession(session))) continue;
      result.push({
        ref: { rootId, sessionId: session.id, kind: session.kind },
        session,
      });
      if (result.length === limit) break;
    }
    return result;
  };
  const rows = computed(() => (enabled() ? catalogRows() : []));
  const hosts = new Map<string, ReturnType<typeof hostResolver>>();
  const version = signal(0);
  const metadata = computed(() => {
    version();
    const projects = new Map<string, CatalogProject[]>();
    const identities = new Map<string, string | null>();
    for (const { rootId } of scopedHosts()) {
      const cache = hosts.get(rootId)?.cache();
      if (!cache) continue;
      projects.set(rootId, cache.projects);
      for (const [key, repo] of cache.identities) identities.set(key, repo);
    }
    return { projects, identities };
  });
  const groupRows = (items: ScopedCatalogRow[]) => {
    const { projects, identities } = metadata();
    return groupLogicalProjects(items, projects, identities).filter(
      (group) => group.sessions.length,
    );
  };
  const groups = computed(() =>
    groupRows(unread() ? rows().filter(({ session }) => isUnreadProjectSession(session)) : rows()),
  );
  const publish = () =>
    batch(() => {
      version.update((n) => n + 1);
      const choice = selection();
      if (!choice) return;
      if (choice !== 'grouped') {
        if ('anchor' in choice) {
          const resolved = groupRows([choice.anchor])[0]!;
          if (resolved.key.startsWith('repo:'))
            selection.set({ key: choice.key, repo: resolved.key, name: projectName(resolved) });
        }
        return;
      }
      for (const keys of disclosures) {
        const next = new Map(keys());
        const pending: ScopedCatalogRow[] = [];
        for (const [key, anchor] of next) {
          if (!anchor) continue;
          pending.push(anchor);
          next.delete(key);
        }
        if (!pending.length) continue;
        for (const group of groupRows(pending)) next.set(group.key, pendingAnchor(group));
        keys.set(next);
      }
    });

  const applyChoice = (group: LogicalProjectGroup | 'grouped' | null) => {
    if (group !== 'grouped') {
      for (const keys of disclosures) keys.set(new Map());
    }
    selection.set(group && group !== 'grouped' ? choiceFor(group) : group);
    open.set(false);
  };
  effect(() => {
    selectedScopeRootId();
    showingArchivedSessions();
    applyChoice(null);
  });
  effect(() => {
    const saved = new Set(savedHosts().map((host) => host.rootId));
    for (const [rootId, resolver] of hosts) {
      if (!saved.has(rootId)) {
        resolver.schedule(undefined, []);
        hosts.delete(rootId);
        const choice = untracked(selection);
        if (choice === 'grouped') {
          for (const keys of disclosures) {
            keys.update(
              (entries) => new Map([...entries].filter(([, row]) => row?.ref.rootId !== rootId)),
            );
          }
        } else if (choice && 'anchor' in choice && choice.anchor.ref.rootId === rootId) {
          applyChoice(null);
        }
      }
    }
    const byHost = new Map<string, ScopedCatalogRow[]>();
    for (const row of rows()) {
      const rootId = row.ref.rootId;
      const list = byHost.get(rootId);
      if (list) list.push(row);
      else byHost.set(rootId, [row]);
      if (!hosts.has(rootId)) hosts.set(rootId, hostResolver(rootId, publish));
    }
    for (const [rootId, resolver] of hosts) {
      const connection = activeHostInfo(rootId);
      resolver.schedule(
        connection && hasAgentEndpoint(connection) ? connection.generation : undefined,
        byHost.get(rootId) ?? [],
      );
    }
  });
  cleanup(() => {
    for (const resolver of hosts.values()) resolver.schedule(undefined, []);
  });

  const selected = computed(() => {
    const choice = selection();
    if (!choice || choice === 'grouped') return null;
    const key = 'repo' in choice ? choice.repo : choice.key;
    const group = groups().find((item) => item.key === key);
    return {
      key,
      name: group ? projectName(group) : choice.name,
    };
  });

  const preview = computed(() => catalogRows(24, unread()), {
    equals: (a, b) =>
      a?.length === b.length &&
      a.every(({ ref, session }, i) => {
        const row = b[i]!;
        return (
          ref.rootId === row.ref.rootId &&
          session.workspace.projectId === row.session.workspace.projectId &&
          session.workspace.path === row.session.workspace.path &&
          checkoutPath(session) === checkoutPath(row.session)
        );
      }),
  });

  const membership = computed(() => {
    // The menu can preview loaded chats without enabling the host resolvers.
    const candidates = enabled() ? groups() : groupRows(preview());
    const bySession = new Map<CatalogSession, LogicalProjectGroup>();
    const names = new Set<string>();
    const duplicates = new Set<string>();
    const filtering = selection() !== null;
    for (const group of candidates) {
      const name = projectName(group);
      if (names.has(name)) duplicates.add(name);
      names.add(name);
    }
    if (filtering) {
      for (const group of unread() ? groupRows(rows()) : candidates)
        for (const row of group.sessions) bySession.set(row.session, group);
    }
    return { bySession, duplicates, candidates };
  });

  const menu = computed(
    () => {
      const { candidates, duplicates } = membership();
      const multipleHosts = scopedHosts().length > 1;
      const shortcuts: {
        key: string;
        checkout: ProjectCheckout;
        label: string;
      }[] = [];
      for (const group of candidates) {
        if (group.checkouts.length !== 1 || duplicates.has(projectName(group))) continue;
        const checkout = group.checkouts[0]!;
        shortcuts.push({
          key: group.key,
          checkout,
          label: multipleHosts ? checkoutLabel(checkout) : projectName(group),
        });
        if (shortcuts.length === 3) break;
      }
      return {
        shortcuts,
        selected: selected(),
        scope: selectedScopeRootId(),
        archived: showingArchivedSessions(),
      };
    },
    { equals: (a, b) => JSON.stringify(a) === JSON.stringify(b) },
  );

  const choose = (group: LogicalProjectGroup | 'grouped' | null) => {
    const current = grouped() ? 'grouped' : (selected()?.key ?? null);
    const next = group === 'grouped' ? group : (group?.key ?? null);
    if (current === next) {
      open.set(false);
      return;
    }
    applyChoice(group);
    hapticSelection();
  };

  const chooseShortcut = (key: string, checkout: ProjectCheckout) => {
    // A displayed shortcut can have moved out of the preview or resolved to a repo.
    const current = enabled() ? groups() : groupRows(catalogRows(Infinity, unread()));
    const group =
      current.find((item) => item.key === key) ??
      (!key.startsWith('repo:') &&
        current.find(
          (item) =>
            item.key.startsWith('repo:') &&
            item.checkouts.some(
              (c) =>
                c.rootId === checkout.rootId &&
                c.path === checkout.path &&
                c.projectId === checkout.projectId,
            ),
        ));
    if (group) choose(group);
  };

  const title = (group: LogicalProjectGroup) => {
    const name = projectName(group);
    return membership().duplicates.has(name) ? sectionTitle(group, name) : name;
  };
  const toggle = (keys: typeof expanded, group: LogicalProjectGroup) => {
    const next = new Map(keys());
    if (!next.delete(group.key)) next.set(group.key, pendingAnchor(group));
    keys.set(next);
  };
  return {
    open,
    menu,
    chooseShortcut,
    groups,
    selected,
    choose,
    selectionKey,
    grouped,
    projectFor: (session: CatalogSession) => membership().bySession.get(session),
    title,
    disclosure: (group: LogicalProjectGroup): ProjectDisclosure => ({
      limited: group.sessions.some(({ session }) => session.workspace.projectId != null),
      collapsed: () => collapsed().has(group.key),
      expanded: () => expanded().has(group.key),
      toggleGroup: () => toggle(collapsed, group),
      togglePreview: () => toggle(expanded, group),
    }),
  };
}
