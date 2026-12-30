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

import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test, { after, before } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { desktopSidebarGroups, mergeBakaChildren } from '../app/conversationGroups.ts';
import { workspaceSessions } from '../app/sessionNesting.ts';

let listActiveGroupSessions;
let removeSidebarProject;
let teardownRuntime;

function createSignal(initial) {
  let value = initial;
  const read = () => value;
  read.set = (next) => {
    value = typeof next === 'function' ? next(value) : next;
  };
  read.update = (fn) => {
    value = fn(value);
  };
  return read;
}

before(async () => {
  const cleanups = [];
  globalThis.__makaProjectRegistrationTestNsh = {
    host: {},
    signal: createSignal,
    cleanup: (fn) => {
      cleanups.push(fn);
    },
  };
  const hooks = registerHooks({
    resolve(specifier, context, nextResolve) {
      if (specifier === 'nsh') {
        return { url: 'maka-test:///nsh-project-registration', shortCircuit: true };
      }
      if (specifier === 'maka/host') {
        return { url: 'maka-test:///maka-host-project-registration', shortCircuit: true };
      }
      if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
        try {
          return nextResolve(specifier, context);
        } catch {
          const base = new URL(specifier, context.parentURL);
          const filePath = fileURLToPath(base);
          const candidates = filePath.endsWith('.js')
            ? [filePath.slice(0, -3) + '.ts', filePath]
            : [filePath + '.ts', filePath + '/index.ts'];
          for (const candidate of candidates) {
            if (existsSync(candidate)) {
              return { url: pathToFileURL(candidate).href, shortCircuit: true };
            }
          }
        }
      }
      return nextResolve(specifier, context);
    },
    load(url, context, nextLoad) {
      if (url === 'maka-test:///nsh-project-registration') {
        return {
          format: 'module',
          shortCircuit: true,
          source:
            'const api = globalThis.__makaProjectRegistrationTestNsh; export const { cleanup, host, signal } = api;',
        };
      }
      if (url === 'maka-test:///maka-host-project-registration') {
        return {
          format: 'module',
          shortCircuit: true,
          source: "export const host = { systemLocale: 'en-US' };",
        };
      }
      return nextLoad(url, context);
    },
  });
  teardownRuntime = () => {
    for (const fn of cleanups.splice(0)) fn();
    hooks.deregister();
    delete globalThis.__makaProjectRegistrationTestNsh;
  };
  ({ listActiveGroupSessions, removeSidebarProject } = await import(
    '../app/projectRegistration.ts'
  ));
});

after(() => {
  teardownRuntime?.();
});

let nextUpdatedAt = 1;

function makeSession(id, overrides = {}) {
  return {
    id,
    kind: 'agent',
    revision: 1,
    updatedAt: nextUpdatedAt++,
    parentSessionId: null,
    ancestorIds: [],
    pinned: false,
    archived: false,
    homeRoom: null,
    workspace: { path: '/work/loose', projectId: null },
    ...overrides,
  };
}

/**
 * Mirrors desktop sidebar project-mode visibility: backend roots_only admission (active parents
 * hide children, archived parents promote orphans), Baka direct-child merge, workspaceSessions,
 * and desktopSidebarGroups.
 */
function sidebarProjectGroups({
  sessions,
  projects = [],
  bakaId = null,
  nativeWorkers = new Set(),
}) {
  const activeIds = new Set(
    sessions.filter((session) => !session.archived).map((session) => session.id),
  );
  const roots = sessions.filter(
    (session) =>
      !session.archived &&
      session.homeRoom == null &&
      (session.parentSessionId === null ||
        session.pinned ||
        !activeIds.has(session.parentSessionId)),
  );
  const bakaChildren = bakaId
    ? sessions.filter((session) => !session.archived && session.parentSessionId === bakaId)
    : [];
  const merged = mergeBakaChildren(roots, bakaChildren, nativeWorkers);
  const visible = workspaceSessions(merged, bakaId, 'all', true, nativeWorkers);
  return desktopSidebarGroups(visible, projects, [], {
    mode: 'project',
    withEmpty: false,
    attachBubbles: false,
  });
}

function makeHost({
  rootId = 'local',
  sessions,
  outbox = { enabled: true, sessionId: 'baka' },
  workItems = { sessionId: 'baka', items: [] },
  supportsWorkItems = true,
  onWorkItemsQuery,
}) {
  return {
    rootId,
    async hasMethod(endpoint, method) {
      return endpoint === 'agent' && method === 'bakaWorkItems' && supportsWorkItems;
    },
    async query(endpoint, method, payload) {
      if (endpoint === 'agent' && method === 'list') {
        const active = sessions.filter((session) => !session.archived);
        let scoped = active;
        if (payload?.scope?.kind === 'project') {
          scoped = active.filter(
            (session) => session.workspace.projectId === payload.scope.projectId,
          );
        } else if (payload?.scope?.kind === 'workspace') {
          const seed = sessions.find((session) => session.id === payload.scope.sessionId);
          scoped = seed
            ? active.filter((session) => session.workspace.path === seed.workspace.path)
            : [];
        }
        return {
          revision: 'rev-1',
          sessions: scoped,
          after: null,
        };
      }
      if (endpoint === 'agent' && method === 'sessionMetadata') {
        const bySessionId = new Map(sessions.map((session) => [session.id, session]));
        return {
          sessions: payload.sessionIds
            .map((id) => bySessionId.get(id))
            .filter(Boolean)
            .map((session) => ({
              id: session.id,
              kind: session.kind,
              title: session.id,
              workspacePath: session.workspace.path,
              parentSessionId: session.parentSessionId,
              ancestorIds: session.ancestorIds,
              archived: session.archived,
            })),
        };
      }
      if (endpoint === 'agent' && method === 'bakaOutbox') {
        return outbox;
      }
      if (endpoint === 'agent' && method === 'bakaWorkItems') {
        onWorkItemsQuery?.();
        return workItems;
      }
      throw new Error(`Unexpected query: ${endpoint}.${method}`);
    },
    async pendingControls() {
      return [];
    },
    async control(method, payload) {
      if (method === 'project' && payload.kind === 'archive') {
        return {
          operationId: 'op-archive-project',
          reply: {
            receipt: {
              kind: 'recorded',
              outcome: {
                kind: 'returned',
                result: {
                  kind: 'success',
                  value: {
                    kind: 'committed',
                    project: {
                      reference: payload.project,
                      archived: true,
                      name: 'Demo',
                      path: '/work/proj',
                    },
                  },
                },
              },
            },
          },
        };
      }
      throw new Error(`Unexpected control: ${method}`);
    },
    async recoverControl() {
      throw new Error('Unexpected recoverControl');
    },
    async dismissControl() {},
  };
}

test('path removal clears the real sidebar folder group including orphans beneath archived intermediates under active native workers', async () => {
  const registeredProject = {
    reference: { id: 'proj-1', revision: 1 },
    archived: false,
    name: 'Proj 1',
    path: '/work/loose',
  };
  const sessions = [
    makeSession('baka'),
    makeSession('worker-archived', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
      archived: true,
    }),
    makeSession('grandchild-of-archived-worker', {
      parentSessionId: 'worker-archived',
      ancestorIds: ['worker-archived', 'baka'],
    }),
    makeSession('detached-baka-child', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
    }),
    makeSession('direct-mode-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
    }),
    makeSession('adopted-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
    }),
    makeSession('active-native-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
    }),
    makeSession('active-native-worker-child', {
      parentSessionId: 'active-native-worker',
      ancestorIds: ['active-native-worker', 'baka'],
    }),
    makeSession('active-native-worker-fallback-child', {
      parentSessionId: 'active-native-worker',
      ancestorIds: [],
    }),
    makeSession('archived-mid-under-active-worker', {
      parentSessionId: 'active-native-worker',
      ancestorIds: ['active-native-worker', 'baka'],
      archived: true,
    }),
    makeSession('orphan-under-active-worker', {
      parentSessionId: 'archived-mid-under-active-worker',
      ancestorIds: ['archived-mid-under-active-worker', 'active-native-worker', 'baka'],
    }),
    makeSession('orphan-under-active-worker-child', {
      parentSessionId: 'orphan-under-active-worker',
      ancestorIds: [
        'orphan-under-active-worker',
        'archived-mid-under-active-worker',
        'active-native-worker',
        'baka',
      ],
    }),
    makeSession('other-workspace-native-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
      workspace: { path: '/work/other', projectId: null },
    }),
    makeSession('other-workspace-active-mid', {
      parentSessionId: 'other-workspace-native-worker',
      ancestorIds: ['other-workspace-native-worker', 'baka'],
      workspace: { path: '/work/other', projectId: null },
    }),
    makeSession('cross-workspace-active-grandchild', {
      parentSessionId: 'other-workspace-active-mid',
      ancestorIds: ['other-workspace-active-mid', 'other-workspace-native-worker', 'baka'],
    }),
    makeSession('other-workspace-archived-mid', {
      parentSessionId: 'other-workspace-native-worker',
      ancestorIds: ['other-workspace-native-worker', 'baka'],
      workspace: { path: '/work/other', projectId: null },
      archived: true,
    }),
    makeSession('cross-workspace-orphan-grandchild', {
      parentSessionId: 'other-workspace-archived-mid',
      ancestorIds: ['other-workspace-archived-mid', 'other-workspace-native-worker', 'baka'],
    }),
    makeSession('remote-owned-native-worker', {
      parentSessionId: 'remote-baka',
      ancestorIds: ['remote-baka'],
    }),
    makeSession('remote-owned-native-worker-child', {
      parentSessionId: 'remote-owned-native-worker',
      ancestorIds: ['remote-owned-native-worker', 'remote-baka'],
    }),
    makeSession('same-id-as-other-root-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
    }),
    makeSession('room-exclusive-agent', {
      homeRoom: 'room-1',
    }),
    makeSession('pinned-session', {
      pinned: true,
    }),
    makeSession('already-archived', {
      archived: true,
    }),
    makeSession('registered-project-session', {
      workspace: { path: '/work/loose', projectId: 'proj-1' },
    }),
    makeSession('different-path-session', {
      workspace: { path: '/work/other', projectId: null },
    }),
  ];

  const host = makeHost({
    rootId: 'local',
    sessions,
    outbox: { enabled: true, sessionId: 'baka' },
    workItems: {
      sessionId: 'baka',
      items: [
        {
          id: 'item-archived-worker',
          mode: 'managed',
          members: [
            {
              rootId: 'local',
              sessionId: 'worker-archived',
              adopted: false,
              archived: true,
            },
          ],
        },
        {
          id: 'item-active',
          mode: 'managed',
          members: [
            {
              rootId: 'local',
              sessionId: 'active-native-worker',
              adopted: false,
              archived: false,
            },
            {
              rootId: 'local',
              sessionId: 'other-workspace-native-worker',
              adopted: false,
              archived: false,
            },
            {
              rootId: 'local',
              sessionId: 'adopted-worker',
              adopted: true,
              archived: false,
            },
            {
              rootId: 'other-root',
              sessionId: 'same-id-as-other-root-worker',
              adopted: false,
              archived: false,
            },
          ],
        },
        {
          id: 'item-direct',
          mode: 'direct',
          members: [
            {
              rootId: 'local',
              sessionId: 'direct-mode-worker',
              adopted: false,
              archived: false,
            },
          ],
        },
      ],
    },
  });

  const remoteNativeWorkers = new Set(['remote-owned-native-worker']);
  const sidebarNativeWorkers = new Set([
    'active-native-worker',
    'other-workspace-native-worker',
    'remote-owned-native-worker',
  ]);
  const beforeGroups = sidebarProjectGroups({
    sessions,
    projects: [registeredProject],
    bakaId: 'baka',
    nativeWorkers: sidebarNativeWorkers,
  });
  const looseGroupBefore = beforeGroups.find((group) => group.key === 'path:/work/loose');
  assert.ok(looseGroupBefore);
  assert.deepEqual([...looseGroupBefore.sessions].sort(), [
    'adopted-worker',
    'cross-workspace-orphan-grandchild',
    'detached-baka-child',
    'direct-mode-worker',
    'grandchild-of-archived-worker',
    'orphan-under-active-worker',
    'same-id-as-other-root-worker',
  ]);

  const target = {
    kind: 'path',
    path: '/work/loose',
    seedSessionId: 'orphan-under-active-worker',
  };
  const listed = await listActiveGroupSessions(host, target, remoteNativeWorkers);
  const expectedIds = [
    'grandchild-of-archived-worker',
    'detached-baka-child',
    'direct-mode-worker',
    'adopted-worker',
    'orphan-under-active-worker',
    'orphan-under-active-worker-child',
    'cross-workspace-orphan-grandchild',
    'same-id-as-other-root-worker',
  ];
  assert.deepEqual(
    listed.map((session) => session.id),
    expectedIds,
  );
  for (const visibleId of looseGroupBefore.sessions) {
    assert.ok(expectedIds.includes(visibleId), `Expected visible row ${visibleId} in removal list`);
  }

  const result = await removeSidebarProject({
    host,
    target: { kind: 'path' },
    sessions: listed.map((session) => ({ id: session.id, revision: session.revision })),
    archiveSession: async ({ id }) => {
      const targetSession = sessions.find((session) => session.id === id);
      assert.ok(targetSession);
      targetSession.archived = true;
    },
  });
  assert.deepEqual(result.archivedSessions, expectedIds);
  assert.equal(result.archivedProject, null);

  const afterGroups = sidebarProjectGroups({
    sessions,
    projects: [registeredProject],
    bakaId: 'baka',
    nativeWorkers: sidebarNativeWorkers,
  });
  assert.equal(
    afterGroups.find((group) => group.key === 'path:/work/loose'),
    undefined,
  );
  assert.deepEqual(await listActiveGroupSessions(host, target, remoteNativeWorkers), []);
  for (const preservedId of [
    'active-native-worker',
    'active-native-worker-child',
    'active-native-worker-fallback-child',
    'cross-workspace-active-grandchild',
    'remote-owned-native-worker',
    'remote-owned-native-worker-child',
    'room-exclusive-agent',
    'pinned-session',
    'registered-project-session',
  ]) {
    assert.equal(
      sessions.find((session) => session.id === preservedId)?.archived,
      false,
      `Expected ${preservedId} to remain unarchived`,
    );
  }
});

test('skips bakaWorkItems when Baka is disabled or method is unavailable while still archiving visible Baka descendants', async () => {
  let workItemQueries = 0;
  const sessions = [
    makeSession('baka'),
    makeSession('orphan-descendant', {
      parentSessionId: 'old-worker',
      ancestorIds: ['old-worker', 'baka'],
    }),
    makeSession('room-agent', {
      homeRoom: 'room-2',
    }),
    makeSession('remote-worker', {
      parentSessionId: 'remote-baka',
      ancestorIds: ['remote-baka'],
    }),
  ];

  const disabledHost = makeHost({
    sessions,
    outbox: { enabled: false, sessionId: 'baka' },
    supportsWorkItems: true,
    onWorkItemsQuery: () => {
      workItemQueries += 1;
    },
  });
  const target = { kind: 'path', path: '/work/loose', seedSessionId: 'orphan-descendant' };
  const fromDisabled = await listActiveGroupSessions(
    disabledHost,
    target,
    new Set(['remote-worker']),
  );
  assert.equal(workItemQueries, 0);
  assert.deepEqual(
    fromDisabled.map((session) => session.id),
    ['orphan-descendant'],
  );

  const unsupportedHost = makeHost({
    sessions,
    outbox: { enabled: true, sessionId: 'baka' },
    supportsWorkItems: false,
    onWorkItemsQuery: () => {
      workItemQueries += 1;
    },
  });
  const fromUnsupported = await listActiveGroupSessions(
    unsupportedHost,
    target,
    new Set(['remote-worker']),
  );
  assert.equal(workItemQueries, 0);
  assert.deepEqual(
    fromUnsupported.map((session) => session.id),
    ['orphan-descendant'],
  );
});

test('registered project removal clears sidebar project group including W -> A(archived) -> L while sparing active native workers', async () => {
  const project = {
    reference: { id: 'proj-1', revision: 1 },
    archived: false,
    name: 'Demo',
    path: '/work/proj',
  };
  const sessions = [
    makeSession('baka', {
      workspace: { path: '/work/proj', projectId: 'proj-1' },
    }),
    makeSession('active-worker', {
      parentSessionId: 'baka',
      ancestorIds: ['baka'],
      workspace: { path: '/work/proj', projectId: 'proj-1' },
    }),
    makeSession('archived-mid', {
      parentSessionId: 'active-worker',
      ancestorIds: ['active-worker', 'baka'],
      workspace: { path: '/work/proj', projectId: 'proj-1' },
      archived: true,
    }),
    makeSession('visible-orphan-leaf', {
      parentSessionId: 'archived-mid',
      ancestorIds: ['archived-mid', 'active-worker', 'baka'],
      workspace: { path: '/work/proj', projectId: 'proj-1' },
    }),
    makeSession('room-agent', {
      homeRoom: 'room-3',
      workspace: { path: '/work/proj', projectId: 'proj-1' },
    }),
  ];
  const host = makeHost({
    sessions,
    outbox: { enabled: true, sessionId: 'baka' },
    workItems: {
      sessionId: 'baka',
      items: [
        {
          id: 'item-1',
          mode: 'managed',
          members: [
            { rootId: 'local', sessionId: 'active-worker', adopted: false, archived: false },
          ],
        },
      ],
    },
  });

  const nativeWorkers = new Set(['active-worker']);
  const beforeGroup = sidebarProjectGroups({
    sessions,
    projects: [project],
    bakaId: 'baka',
    nativeWorkers,
  }).find((group) => group.key === 'project:proj-1');
  assert.deepEqual(beforeGroup?.sessions, ['visible-orphan-leaf']);

  const listed = await listActiveGroupSessions(host, { kind: 'project', project });
  assert.deepEqual(
    listed.map((session) => session.id),
    ['visible-orphan-leaf'],
  );

  const result = await removeSidebarProject({
    host,
    target: { kind: 'project', project },
    sessions: listed.map((session) => ({ id: session.id, revision: session.revision })),
    archiveSession: async ({ id }) => {
      const targetSession = sessions.find((session) => session.id === id);
      assert.ok(targetSession);
      targetSession.archived = true;
    },
  });
  assert.deepEqual(result.archivedSessions, ['visible-orphan-leaf']);
  assert.equal(result.archivedProject?.archived, true);

  const afterGroups = sidebarProjectGroups({
    sessions,
    projects: [{ ...project, archived: true }],
    bakaId: 'baka',
    nativeWorkers,
  });
  assert.equal(
    afterGroups.find((group) => group.key === 'project:proj-1'),
    undefined,
  );
  assert.equal(sessions.find((session) => session.id === 'active-worker')?.archived, false);
  assert.equal(sessions.find((session) => session.id === 'room-agent')?.archived, false);
});
