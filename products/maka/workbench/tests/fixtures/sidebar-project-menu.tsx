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

import { mount, signal, Text, View } from 'nsh';
import type {
  AgentProject,
  AgentSession,
  AgentSessionFilter,
} from '../../../../../packages/plugin-sdk/src/index.js';
import type { BrowserScope, Browsing } from '../../app/browsing';
import { HostProvider, type Host } from '../../app/host';
import { installWorkbenchLocaleCatalog } from '../../app/localeCatalog';
import { ProjectRemoveDialog, ProjectRenameDialog } from '../../app/ProjectActions';
import {
  archiveProject,
  listActiveGroupSessions,
  type SidebarProjectRemoveTarget,
} from '../../app/projectRegistration';
import { WorkspaceBrowser } from '../../app/WorkspaceBrowser';

const noop = () => {};
const asyncNoop = async () => {};
const empty = async () => [];
const reply = (value: unknown) => ({
  operationId: 'op-1',
  reply: {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'returned', result: { kind: 'success', value } },
    },
  },
});

const makeProject = (id: string, name: string, path: string, archived = false, rev = 'a') =>
  ({
    reference: { id, revision: rev.repeat(64) },
    name,
    archived,
    available: true,
    path,
  }) as AgentProject;

const makeSession = (
  id: string,
  title: string,
  path: string,
  opts: {
    projectId?: string | null;
    pinned?: boolean;
    archived?: boolean;
    parentSessionId?: string | null;
  } = {},
) =>
  ({
    id,
    revision: 'r1',
    title,
    labels: [],
    pinned: opts.pinned ?? false,
    archived: opts.archived ?? false,
    parentSessionId: opts.parentSessionId ?? null,
    activity: 'idle',
    workspace: { path, projectId: opts.projectId ?? null },
  }) as unknown as AgentSession;

function Fixture() {
  const scope = signal<BrowserScope>({ kind: 'all' });
  const filter = signal<AgentSessionFilter>('all');
  let serverProjects: AgentProject[] = [
    makeProject('p-alpha', 'Alpha', '/work/alpha'),
    makeProject('p-beta', 'Beta', '/work/beta'),
  ];
  let serverSessions: AgentSession[] = [
    makeSession('s-bot', 'Maka Bot', '/work/alpha', { projectId: 'p-alpha' }),
    makeSession('s-bot-worker', 'Bot task', '/work/alpha', {
      projectId: 'p-alpha',
      parentSessionId: 's-bot',
    }),
    makeSession('s-pin', 'Pinned alpha', '/work/alpha', { projectId: 'p-alpha', pinned: true }),
    makeSession('s-alpha-root', 'Fix parser', '/work/alpha', { projectId: 'p-alpha' }),
    makeSession('s-alpha-child', 'Child task', '/work/alpha', {
      projectId: 'p-alpha',
      parentSessionId: 's-alpha-root',
    }),
    makeSession('s-unloaded', 'Pending project session', '/work/unloaded', {
      projectId: 'p-unloaded',
    }),
    makeSession('s-wt', 'Review PR #7052', '/tmp/sub/worktree'),
  ];
  const visibleSessions = () =>
    serverSessions.filter((s) => !s.archived && (s.parentSessionId === null || s.pinned));
  const sessions = signal<AgentSession[]>(visibleSessions());
  const projects = signal<AgentProject[]>(serverProjects.map((p) => ({ ...p })));
  const collapsed = signal<ReadonlySet<string>>(new Set());
  const overlay = signal<
    | { kind: 'rename'; instance: number; project: AgentProject }
    | {
        kind: 'remove';
        instance: number;
        target: SidebarProjectRemoveTarget;
        initialSessions?: readonly AgentSession[];
      }
    | null
  >(null);
  let nextOverlay = 0;
  const counts = signal({ renames: 0, archives: 0, archivedSessions: 0 });
  const bump = (key: keyof ReturnType<typeof counts>) =>
    counts.set({ ...counts(), [key]: counts()[key] + 1 });

  const browsing: Browsing = {
    scope,
    filter,
    sessions,
    projects,
    needsYouCount: () => 0,
    hasMore: () => false,
    loading: () => false,
    waitingForRevision: () => false,
    error: () => '',
    groupedSessions: () => [],
    sessionGroups: () => [],
    sessionGroupsLoaded: () => true,
    sessionGroupsError: () => '',
    setGroupedSessionsActive: () => {},
    projectError: () => '',
    setScope: (next) => scope.set(next),
    setFilter: (next) => filter.set(next),
    loadMore: async () => 'complete',
    refresh: async () => {
      projects.set(serverProjects.map((p) => ({ ...p })));
      sessions.set(visibleSessions());
    },
  };

  const host = {
    pendingControls: empty,
    recoverControl: async () => ({}),
    dismissControl: asyncNoop,
    query: async (_ep: string, method: string, input: any) => {
      if (method === 'botOutbox') return { sessionId: 's-bot' };
      if (method !== 'list') throw new Error('unexpected query ' + method);
      const listScope = input.scope;
      let matching = serverSessions.filter((s) => !s.archived);
      if (listScope.kind === 'project') {
        matching = matching.filter((s) => s.workspace.projectId === listScope.projectId);
      } else if (listScope.kind === 'workspace') {
        const seed = serverSessions.find((s) => s.id === listScope.sessionId);
        matching = seed ? matching.filter((s) => s.workspace.path === seed.workspace.path) : [];
      }
      return { revision: 'rev-1', sessions: matching, after: null };
    },
    control: async (_method: string, input: any) => {
      const target = serverProjects.find((p) => p.reference.id === input.project.id);
      if (!target) return reply({ kind: 'unavailable' });
      if (input.kind === 'rename') {
        bump('renames');
        const updated = makeProject(
          target.reference.id,
          String(input.name),
          target.path ?? '/work/alpha',
          false,
          'b',
        );
        serverProjects = serverProjects.map((p) =>
          p.reference.id === updated.reference.id ? updated : p,
        );
        return reply({ kind: 'committed', project: updated });
      }
      if (input.kind === 'archive') {
        bump('archives');
        const updated = makeProject(
          target.reference.id,
          target.name,
          target.path ?? '/work/alpha',
          true,
          'c',
        );
        serverProjects = serverProjects.map((p) =>
          p.reference.id === updated.reference.id ? updated : p,
        );
        return reply({ kind: 'committed', project: updated });
      }
      return reply({ kind: 'invalid' });
    },
  } as unknown as Host;

  const startRemove = (target: SidebarProjectRemoveTarget) => {
    if (target.kind !== 'project' || target.project.archived || target.knownSessionCount > 0) {
      overlay.set({ kind: 'remove', instance: ++nextOverlay, target });
      return;
    }
    const project = target.project;
    void (async () => {
      const active = await listActiveGroupSessions(host, target);
      if (active.length > 0) {
        overlay.set({ kind: 'remove', instance: ++nextOverlay, target, initialSessions: active });
        return;
      }
      await archiveProject(host, project);
      await browsing.refresh();
    })();
  };

  return (
    <HostProvider value={host}>
      <View style={{ flex: 1, flexDirection: 'row' }}>
        <View style={{ width: 280, height: '100%' }}>
          <WorkspaceBrowser
            browsing={browsing}
            docked={() => true}
            connectionLost={() => false}
            selected={() => null}
            switching={() => false}
            focusRequest={() => false}
            focusHandled={noop}
            attach={noop}
            close={noop}
            collapse={noop}
            selectSession={async () => true}
            create={asyncNoop}
            newConversation={noop}
            botSession={() => 's-bot'}
            renameProject={(project) =>
              overlay.set({ kind: 'rename', instance: ++nextOverlay, project })
            }
            removeProject={startRemove}
            settings={noop}
            search={noop}
            changeSession={asyncNoop}
            collapsedGroups={collapsed}
          />
        </View>
        <View style={{ flex: 1, padding: 12 }}>
          <Text>
            {'renames:' +
              counts().renames +
              ' archives:' +
              counts().archives +
              ' archivedSessions:' +
              counts().archivedSessions}
          </Text>
        </View>
        <Each of={overlay() ? [overlay()!] : []} key={(item) => item.instance}>
          {(item) => {
            const current = item();
            return current.kind === 'rename' ? (
              <ProjectRenameDialog
                project={current.project}
                close={() => overlay.set(null)}
                renamed={async () => {
                  await browsing.refresh();
                }}
              />
            ) : (
              <ProjectRemoveDialog
                target={current.target}
                initialSessions={current.initialSessions}
                archiveSession={async (session) => {
                  bump('archivedSessions');
                  serverSessions = serverSessions.map((s) =>
                    s.id === session.id ? { ...s, archived: true } : s,
                  );
                }}
                close={() => overlay.set(null)}
                removed={async () => {
                  await browsing.refresh();
                }}
              />
            );
          }}
        </Each>
      </View>
    </HostProvider>
  );
}

installWorkbenchLocaleCatalog();
mount(Fixture);
