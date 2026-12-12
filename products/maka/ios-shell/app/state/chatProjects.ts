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

import { cleanup, computed, effect, signal, untracked } from 'nsh';
import {
  checkoutKey,
  checkoutPath,
  groupLogicalProjects,
  normalizeRepositoryIdentity,
  type CatalogProject,
  type CatalogSession,
  type LogicalProjectGroup,
  type ScopedCatalogRow,
} from '../../../workbench/app/scopedRoots';
import { hasAgentEndpoint, hostQuery, type ServiceMethods } from '../bridge';
import { activeHostInfo, scopedHosts, selectedScopeRootId } from './hostPool';
import {
  catalogSessions,
  listHostProjects,
  type ScopedSession,
  showingArchivedSessions,
} from './sessions';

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

export function groupRecentChats(
  items: readonly ScopedSession[],
  groups: readonly LogicalProjectGroup[],
) {
  const membership = new Map<CatalogSession, LogicalProjectGroup>();
  const names = new Set<string>();
  const duplicates = new Set<string>();
  for (const group of groups) {
    const name = projectName(group);
    if (names.has(name)) duplicates.add(name);
    names.add(name);
    for (const row of group.sessions) membership.set(row.session, group);
  }

  const sections = new Map<string, { key: string; title: string; items: ScopedSession[] }>();
  const rooms: ScopedSession[] = [];
  for (const item of items) {
    if (item.session.kind === 'room') {
      rooms.push(item);
      continue;
    }
    const group = membership.get(item.session)!;
    let section = sections.get(group.key);
    if (!section) {
      const name = projectName(group);
      const title = duplicates.has(name)
        ? [name, item.hostName, checkoutPath(item.session)].join(' · ')
        : name;
      section = { key: group.key, title, items: [] };
      sections.set(group.key, section);
    }
    section.items.push(item);
  }
  return { rooms, sections: [...sections.values()] };
}

export function createChatProjects() {
  const open = signal(false);
  const selection = signal<
    'grouped' | { key: string; name: string; anchor: ScopedCatalogRow } | null
  >(null);
  const selectionKey = () => {
    const choice = selection();
    return choice === 'grouped' ? choice : choice?.key;
  };
  const enabled = computed(() => open() || selection() !== null);
  const rows = computed(() =>
    enabled()
      ? catalogSessions()
          .filter(({ session }) => session.kind === 'agent')
          .map(({ rootId, session }) => ({
            ref: { rootId, sessionId: session.id, kind: session.kind },
            session,
          }))
      : [],
  );
  const connections = computed(() =>
    enabled()
      ? JSON.stringify(
          scopedHosts().map(({ rootId }) => [rootId, activeHostInfo(rootId)?.generation]),
        )
      : null,
  );
  const projects = new Map<string, CatalogProject[]>();
  const identities = new Map<string, string | null>();
  const version = signal(0);
  const publish = () => version.update((n) => n + 1);

  effect(() => {
    selectedScopeRootId();
    showingArchivedSessions();
    selection.set(null);
    open.set(false);
  });

  effect(() => {
    const scope = connections();
    projects.clear();
    identities.clear();
    publish();
    if (scope === null) return;
    let alive = true;
    cleanup(() => {
      alive = false;
    });
    const current = () => alive;
    const hosts = untracked(scopedHosts);
    for (const { rootId } of hosts) {
      const connection = untracked(() => activeHostInfo(rootId));
      if (!connection || !hasAgentEndpoint(connection)) continue;
      const registered = new Map<string, string>();
      let running = false;
      let pending: ScopedCatalogRow[] = [];
      const resolve = async () => {
        running = true;
        if (!projects.has(rootId)) {
          try {
            const list = await listHostProjects(rootId, current);
            if (!alive) return;
            for (const project of list) registered.set(project.reference.id, project.path);
            projects.set(rootId, list);
            publish();
          } catch (cause) {
            if (!alive) return;
            console.warn('Could not read chat projects', cause);
            projects.set(rootId, []);
          }
        }
        while (alive && pending.length) {
          const { session } = pending.pop()!;
          const raw = checkoutKey(rootId, checkoutPath(session));
          const id = session.workspace.projectId;
          const path = id == null ? undefined : registered.get(id);
          const project = path == null ? raw : checkoutKey(rootId, path);
          if (identities.has(raw) || identities.get(project)) continue;
          try {
            const repo = await repository(rootId, connection.generation, session.id);
            if (!alive) return;
            identities.set(raw, repo?.identity ?? null);
            if (repo) {
              identities.set(project, repo.identity);
              for (const tree of repo.worktrees)
                identities.set(checkoutKey(rootId, tree.path), repo.identity);
              publish();
            }
          } catch (cause) {
            if (!alive) return;
            console.warn('Could not read chat repository', cause);
            identities.set(raw, null);
          }
        }
        running = false;
      };
      effect(() => {
        pending = rows()
          .filter((row) => row.ref.rootId === rootId)
          .reverse();
        if (pending.length && !running) void resolve();
      });
    }
  });

  const groups = computed(() => {
    version();
    return groupLogicalProjects(rows(), projects, identities).filter(
      (group) => group.sessions.length,
    );
  });
  const selected = computed(() => {
    const choice = selection();
    if (!choice || choice === 'grouped') return null;
    let group = groups().find((item) => item.key === choice.key);
    if (!group) {
      // Git may have resolved since selection, even if the original chat has left the page.
      const [anchor] = groupLogicalProjects([choice.anchor], projects, identities);
      group = groups().find((item) => item.key === anchor!.key);
    }
    return {
      key: group?.key ?? choice.key,
      name: group ? projectName(group) : choice.name,
      sessions: new Set(group?.sessions.map((row) => row.session)),
    };
  });
  const choose = (group: LogicalProjectGroup | 'grouped' | null) => {
    selection.set(
      group && group !== 'grouped'
        ? { key: group.key, name: projectName(group), anchor: group.sessions[0]! }
        : group,
    );
    open.set(false);
  };
  return { open, groups, selected, choose, selectionKey, grouped: () => selection() === 'grouped' };
}
