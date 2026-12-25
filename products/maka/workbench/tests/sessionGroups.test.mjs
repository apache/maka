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
import test from 'node:test';
import {
  browserOrder,
  canDropSessionOnFolder,
  desktopSidebarGroups,
  folderDropTarget,
  folderDropTargetForRoot,
  mergeGroupedSessions,
  projectSessionLimit,
  projectUnreadSessions,
  sessionBelongsToFolder,
  withinLimit,
} from '../app/conversationGroups.ts';
import { groupLogicalProjects } from '../app/scopedRoots.ts';
import {
  createSessionGroupCreationCache,
  executeAssignSessionToLogicalGroup,
  executeDeleteLogicalSessionGroup,
  executeRenameLogicalSessionGroup,
  hasDuplicateGroupName,
  pickPrimaryGroupForName,
  resolveCreateGroupTargetRoot,
  validateUniqueGroupName,
} from '../app/sessionGroupCore.ts';

function makeSession(id, overrides = {}) {
  return {
    id,
    parentSessionId: null,
    pinned: false,
    archived: false,
    hasUnread: false,
    groupId: null,
    tailMessageId: `msg-${id}`,
    workspace: { projectId: 'proj-1', path: '/work/proj-1' },
    ...overrides,
  };
}

test('group mode orders pinned, custom groups (including empty when withEmpty), then ungrouped', () => {
  const customGroups = [
    { id: 'g-1', name: 'Work' },
    { id: 'g-2', name: 'Empty' },
  ];
  const sessions = [
    makeSession('s-pinned', { pinned: true, groupId: 'g-1' }),
    makeSession('s-1', { groupId: 'g-1' }),
    makeSession('s-stale', { groupId: 'deleted-group' }),
    makeSession('s-free', { groupId: null }),
  ];

  const groups = desktopSidebarGroups(sessions, [], [], {
    mode: 'group',
    customGroups,
    withEmpty: true,
    attachBubbles: false,
  });

  assert.deepEqual(
    groups.map((g) => ({ key: g.key, sessions: g.sessions })),
    [
      { key: 'pinned', sessions: ['s-pinned'] },
      { key: 'custom:g-1', sessions: ['s-1'] },
      { key: 'custom:g-2', sessions: [] },
      { key: 'ungrouped', sessions: ['s-stale', 's-free'] },
    ],
  );
});

test('group mode surfaces empty ungrouped drop target when showEmptyUngrouped is set', () => {
  const customGroups = [{ id: 'g-1', name: 'Work' }];
  const sessions = [makeSession('s-1', { groupId: 'g-1' })];

  const normal = desktopSidebarGroups(sessions, [], [], {
    mode: 'group',
    customGroups,
    withEmpty: true,
    attachBubbles: false,
    showEmptyUngrouped: false,
  });
  assert.deepEqual(
    normal.map((g) => g.key),
    ['custom:g-1'],
  );

  const dragging = desktopSidebarGroups(sessions, [], [], {
    mode: 'group',
    customGroups,
    withEmpty: true,
    attachBubbles: false,
    showEmptyUngrouped: true,
  });
  assert.deepEqual(
    dragging.map((g) => ({ key: g.key, sessions: g.sessions })),
    [
      { key: 'custom:g-1', sessions: ['s-1'] },
      { key: 'ungrouped', sessions: [] },
    ],
  );
});

test('custom groups respect the 6-row fold limit, keep unread rows visible, and support projectUnreadSessions', () => {
  const customGroups = [{ id: 'g-1', name: 'Sprint' }];
  const sessions = Array.from({ length: 8 }, (_, index) =>
    makeSession(`s-${index + 1}`, {
      groupId: 'g-1',
      hasUnread: index === 7,
    }),
  );

  const [group] = desktopSidebarGroups(sessions, [], [], {
    mode: 'group',
    customGroups,
    withEmpty: false,
    attachBubbles: false,
  });

  assert.equal(projectSessionLimit(group), 6);
  const shown = withinLimit(group, group.sessions, projectSessionLimit(group), new Set(['s-8']));
  assert.deepEqual(shown, ['s-1', 's-2', 's-3', 's-4', 's-5', 's-6', 's-8']);
  assert.deepEqual(
    projectUnreadSessions(group, sessions).map((s) => s.id),
    ['s-8'],
  );
  assert.deepEqual(browserOrder([group], new Set(['custom:g-1']), 's-1', new Set(), new Set()), [
    's-1',
  ]);
});

test('explicitly grouped unpinned child session appears in its custom group without bubble duplication', () => {
  const customGroups = [{ id: 'g-1', name: 'Work' }];
  const parent = makeSession('s-parent');
  const child = makeSession('s-child', {
    parentSessionId: 's-parent',
    pinned: false,
    groupId: 'g-1',
  });

  const groups = desktopSidebarGroups([parent, child], [], [child], {
    mode: 'group',
    customGroups,
    withEmpty: true,
    attachBubbles: true,
  });

  assert.deepEqual(
    groups.map((g) => ({ key: g.key, sessions: g.sessions, nested: [...g.nested] })),
    [
      { key: 'custom:g-1', sessions: ['s-child'], nested: [] },
      { key: 'ungrouped', sessions: ['s-parent'], nested: [] },
    ],
  );
});

test('mergeGroupedSessions preserves recency order so newer grouped child stays above the 6-row fold', () => {
  const customGroups = [{ id: 'g-1', name: 'Work' }];
  const loadedRoots = Array.from({ length: 6 }, (_, index) =>
    makeSession(`root-${index + 1}`, {
      groupId: 'g-1',
      updatedAt: 600 - index * 100,
    }),
  );
  const newestChild = makeSession('child-new', {
    parentSessionId: 'root-1',
    pinned: false,
    groupId: 'g-1',
    updatedAt: 900,
  });

  const merged = mergeGroupedSessions(loadedRoots, [newestChild, ...loadedRoots]);
  const [group] = desktopSidebarGroups(merged, [], [], {
    mode: 'group',
    customGroups,
    withEmpty: false,
    attachBubbles: false,
  });
  const visible = withinLimit(group, group.sessions, projectSessionLimit(group));
  assert.equal(visible[0], 'child-new');
  assert.equal(visible.length, 6);
});

function makeFakeOps(overrides = {}) {
  const calls = [];
  let seq = 0;
  const ops = {
    async create(host, name) {
      calls.push({ op: 'create', host, name });
      if (overrides.create) return overrides.create(host, name);
      const id = host + '-created-' + ++seq;
      return { id, name, createdAt: 1, updatedAt: 1 };
    },
    async rename(host, groupId, name) {
      calls.push({ op: 'rename', host, groupId, name });
      if (overrides.rename) return overrides.rename(host, groupId, name);
      return { id: groupId, name, createdAt: 1, updatedAt: 2 };
    },
    async remove(host, groupId) {
      calls.push({ op: 'remove', host, groupId });
      if (overrides.remove) return overrides.remove(host, groupId);
    },
    async assign(host, sessionId, groupId) {
      calls.push({ op: 'assign', host, sessionId, groupId });
      if (overrides.assign) return overrides.assign(host, sessionId, groupId);
    },
    uiError(key, values) {
      const err = new Error(values ? key + ':' + JSON.stringify(values) : key);
      err.key = key;
      return err;
    },
  };
  return { calls, ops };
}

test('case-insensitive duplicate group name validation rejects collisions and allows self-recasing', () => {
  const existing = [
    { id: 'g1', name: 'Work', createdAt: 1, updatedAt: 1 },
    { id: 'g2', name: 'Personal', createdAt: 2, updatedAt: 2 },
  ];
  assert.equal(hasDuplicateGroupName(existing, '  WORK '), true);
  assert.equal(hasDuplicateGroupName(existing, 'work', 'g1'), false);
  assert.equal(hasDuplicateGroupName(existing, 'personal', 'g1'), true);
  assert.throws(
    () => validateUniqueGroupName(existing, 'work', (k) => new Error(k)),
    /already exists/,
  );
  assert.equal(
    validateUniqueGroupName(existing, '  WORK ', (k) => new Error(k), 'g1'),
    'WORK',
  );
});

test('pickPrimaryGroupForName deterministically selects the lowest-position (first) matching group', () => {
  const groups = [
    { id: 'g-first', name: 'Work', createdAt: 1, updatedAt: 1 },
    { id: 'g-second', name: 'work', createdAt: 2, updatedAt: 2 },
  ];
  assert.equal(pickPrimaryGroupForName(groups, '  WORK ')?.id, 'g-first');
});

test('executeAssignSessionToLogicalGroup lazily creates missing group on target remote Host before assigning', async () => {
  const { calls, ops } = makeFakeOps();
  const result = await executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-1',
      targetGroup: {
        name: 'Work',
        backing: [{ rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' }],
      },
      existingRootGroups: [{ id: 'win-other', name: 'Other', createdAt: 1, updatedAt: 1 }],
      hostForRoot: (id) => id,
    },
    ops,
  );

  assert.deepEqual(result, { groupId: 'root-win-created-1', created: true });
  assert.deepEqual(calls, [
    { op: 'create', host: 'root-win', name: 'Work' },
    { op: 'assign', host: 'root-win', sessionId: 's-win-1', groupId: 'root-win-created-1' },
  ]);
});

test('executeAssignSessionToLogicalGroup reuses lowest-position existing group on target Host without creating duplicates', async () => {
  const { calls, ops } = makeFakeOps();
  const result = await executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-2',
      targetGroup: {
        name: 'Work',
        backing: [{ rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' }],
      },
      existingRootGroups: [
        { id: 'win-g1', name: 'work', createdAt: 1, updatedAt: 1 },
        { id: 'win-g2', name: 'WORK', createdAt: 2, updatedAt: 2 },
      ],
      hostForRoot: (id) => id,
    },
    ops,
  );

  assert.deepEqual(result, { groupId: 'win-g1', created: false });
  assert.deepEqual(calls, [
    { op: 'assign', host: 'root-win', sessionId: 's-win-2', groupId: 'win-g1' },
  ]);
});

test('executeAssignSessionToLogicalGroup unassigns when targetGroup is null', async () => {
  const { calls, ops } = makeFakeOps();
  const result = await executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-3',
      targetGroup: null,
      existingRootGroups: [],
      hostForRoot: (id) => id,
    },
    ops,
  );
  assert.deepEqual(result, { groupId: null, created: false });
  assert.deepEqual(calls, [
    { op: 'assign', host: 'root-win', sessionId: 's-win-3', groupId: null },
  ]);
});

test('executeRenameLogicalSessionGroup updates online hosts, reports offline hosts, and rejects duplicates before any write', async () => {
  const roots = [
    { rootId: 'root-mac', name: 'MacBook', connected: true, endpoints: ['agent'] },
    { rootId: 'root-win', name: 'Windows PC', connected: false, endpoints: ['agent'] },
  ];
  const logical = {
    key: 'name:work',
    name: 'Work',
    backing: [
      { rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' },
      { rootId: 'root-win', groupId: 'win-g1', name: 'work' },
    ],
    primary: { rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' },
  };
  const groupsByRoot = new Map([
    [
      'root-mac',
      [
        { id: 'mac-g1', name: 'Work', createdAt: 1, updatedAt: 1 },
        { id: 'mac-g2', name: 'Ops', createdAt: 2, updatedAt: 2 },
      ],
    ],
  ]);

  // Duplicate collision blocks before any mutation.
  const dup = makeFakeOps();
  await assert.rejects(
    executeRenameLogicalSessionGroup(
      { group: logical, rawName: ' ops ', roots, groupsByRoot, hostForRoot: (id) => id },
      dup.ops,
    ),
    /already exists/,
  );
  assert.equal(dup.calls.length, 0);

  // Valid rename updates online MacBook and reports offline Windows PC.
  const ok = makeFakeOps();
  const summary = await executeRenameLogicalSessionGroup(
    { group: logical, rawName: 'Projects', roots, groupsByRoot, hostForRoot: (id) => id },
    ok.ops,
  );
  assert.deepEqual(summary, {
    updatedRootIds: ['root-mac'],
    offlineRootNames: ['Windows PC'],
    failed: [],
  });
  assert.deepEqual(ok.calls, [
    { op: 'rename', host: 'root-mac', groupId: 'mac-g1', name: 'Projects' },
  ]);
});

test('executeDeleteLogicalSessionGroup deletes across online hosts, handles duplicate backings, offline skips, and partial failures', async () => {
  const roots = [
    { rootId: 'root-mac', name: 'MacBook', connected: true, endpoints: ['agent'] },
    { rootId: 'root-linux', name: 'Linux Box', connected: true, endpoints: ['agent'] },
    { rootId: 'root-win', name: 'Windows PC', connected: false, endpoints: ['agent'] },
  ];
  const logical = {
    key: 'name:work',
    name: 'Work',
    backing: [
      { rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' },
      { rootId: 'root-mac', groupId: 'mac-g2', name: 'work' },
      { rootId: 'root-linux', groupId: 'lin-g1', name: 'Work' },
      { rootId: 'root-win', groupId: 'win-g1', name: 'Work' },
    ],
    primary: { rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' },
  };

  const partial = makeFakeOps({
    remove(host) {
      if (host === 'root-linux') throw new Error('network timeout');
    },
  });
  const summary = await executeDeleteLogicalSessionGroup(
    { group: logical, roots, hostForRoot: (id) => id },
    partial.ops,
  );
  assert.deepEqual(summary.updatedRootIds, ['root-mac']);
  assert.deepEqual(summary.offlineRootNames, ['Windows PC']);
  assert.equal(summary.failed.length, 1);
  assert.equal(summary.failed[0].rootName, 'Linux Box');
  assert.deepEqual(
    partial.calls.filter((c) => c.host === 'root-mac'),
    [
      { op: 'remove', host: 'root-mac', groupId: 'mac-g1' },
      { op: 'remove', host: 'root-mac', groupId: 'mac-g2' },
    ],
  );

  // All hosts offline rejects cleanly.
  const allOffline = makeFakeOps();
  await assert.rejects(
    executeDeleteLogicalSessionGroup(
      {
        group: logical,
        roots: roots.map((r) => ({ ...r, connected: false })),
        hostForRoot: (id) => id,
      },
      allOffline.ops,
    ),
    /This computer is offline/,
  );
});

test('resolveCreateGroupTargetRoot routes + button to filtered computer, local on desktop All, or active online on web All', () => {
  const roots = [
    { rootId: 'mac', name: 'Mac', connected: true, endpoints: ['agent'] },
    { rootId: 'win', name: 'Win', connected: true, endpoints: ['agent'] },
    { rootId: 'off', name: 'Off', connected: false, endpoints: ['agent'] },
  ];
  assert.equal(
    resolveCreateGroupTargetRoot({
      computerFilter: 'win',
      localRootId: 'mac',
      activeRootId: 'mac',
      roots,
    }),
    'win',
  );
  assert.equal(
    resolveCreateGroupTargetRoot({
      computerFilter: null,
      localRootId: 'mac',
      activeRootId: 'win',
      roots,
    }),
    'mac',
  );
  assert.equal(
    resolveCreateGroupTargetRoot({
      computerFilter: null,
      localRootId: null,
      activeRootId: 'win',
      roots,
    }),
    'win',
  );
  assert.equal(
    resolveCreateGroupTargetRoot({
      computerFilter: null,
      localRootId: null,
      activeRootId: 'off',
      roots,
    }),
    'mac',
  );
  assert.equal(
    resolveCreateGroupTargetRoot({
      computerFilter: null,
      localRootId: null,
      activeRootId: 'off',
      roots: [roots[2]],
    }),
    null,
  );
});

test('executeAssignSessionToLogicalGroup deduplicates concurrent and rapid back-to-back lazy group creates before watchSessionGroups catches up', async () => {
  let createCount = 0;
  let releaseCreate;
  const createGate = new Promise((resolve) => {
    releaseCreate = resolve;
  });
  const { calls, ops } = makeFakeOps({
    async create(_host, name) {
      createCount += 1;
      await createGate;
      return { id: 'win-new-' + createCount, name, createdAt: 1, updatedAt: 1 };
    },
  });
  const cache = createSessionGroupCreationCache();
  const targetGroup = {
    name: 'Work',
    backing: [{ rootId: 'root-mac', groupId: 'mac-g1', name: 'Work' }],
  };

  // 1. Two concurrent moves onto root-win (which has no Work group yet) must share one create.
  const p1 = executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-1',
      targetGroup,
      existingRootGroups: [],
      hostForRoot: (id) => id,
      creationCache: cache,
    },
    ops,
  );
  const p2 = executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-2',
      targetGroup: { name: '  WORK ', backing: targetGroup.backing },
      existingRootGroups: [],
      hostForRoot: (id) => id,
      creationCache: cache,
    },
    ops,
  );
  releaseCreate();
  const [r1, r2] = await Promise.all([p1, p2]);
  assert.equal(createCount, 1);
  assert.equal(r1.groupId, 'win-new-1');
  assert.equal(r2.groupId, 'win-new-1');

  // 2. Immediate follow-up move before watchSessionGroups pushes the new group still reuses cached id.
  const r3 = await executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-3',
      targetGroup,
      existingRootGroups: [],
      hostForRoot: (id) => id,
      creationCache: cache,
    },
    ops,
  );
  assert.equal(
    createCount,
    1,
    'back-to-back move before subscription push must not create a duplicate group',
  );
  assert.equal(r3.groupId, 'win-new-1');
  assert.equal(calls.filter((c) => c.op === 'assign').length, 3);

  // 3. Invalidating the root (e.g. after delete/rename) clears cached id so next move can recreate.
  cache.invalidateRoot('root-win');
  const r4 = await executeAssignSessionToLogicalGroup(
    {
      targetRootId: 'root-win',
      sessionId: 's-win-4',
      targetGroup,
      existingRootGroups: [],
      hostForRoot: (id) => id,
      creationCache: cache,
    },
    ops,
  );
  assert.equal(createCount, 2);
  assert.equal(r4.groupId, 'win-new-2');
});

test('folderDropTarget and folderDropTargetForRoot resolve local and same-computer remote folders safely', () => {
  const activeProject = {
    reference: { id: 'proj-a' },
    name: 'Alpha',
    archived: false,
    available: true,
    path: '/work/alpha',
  };
  const unavailableProject = {
    reference: { id: 'proj-offline' },
    name: 'Offline',
    archived: false,
    available: false,
    path: '/work/offline',
  };
  const archivedProject = {
    reference: { id: 'proj-archived' },
    name: 'Archived',
    archived: true,
    available: true,
    path: '/work/archived',
  };

  const groups = desktopSidebarGroups(
    [
      makeSession('s-pinned', { pinned: true }),
      makeSession('s-path', { workspace: { projectId: null, path: '/tmp/scratch' } }),
      makeSession('s-offline', {
        workspace: { projectId: 'proj-offline', path: '/work/offline' },
      }),
      makeSession('s-archived', {
        workspace: { projectId: 'proj-archived', path: '/work/archived' },
      }),
    ],
    [activeProject, unavailableProject, archivedProject],
    [],
    { mode: 'project', withEmpty: true, attachBubbles: false },
  ).map((group) => ({
    ...group,
    name: group.pinned
      ? 'Pinned'
      : (group.project?.name ?? group.path?.split('/').filter(Boolean).at(-1) ?? ''),
  }));

  const byKey = new Map(groups.map((g) => [g.key, g]));
  assert.equal(folderDropTarget(byKey.get('pinned')), null);
  assert.deepEqual(folderDropTarget(byKey.get('project:proj-a')), {
    groupKey: 'project:proj-a',
    projectId: 'proj-a',
    path: '/work/alpha',
    label: 'Alpha',
  });
  assert.equal(folderDropTarget(byKey.get('project:proj-offline')), null);
  assert.equal(folderDropTarget(byKey.get('project:proj-archived')), null);
  // Unregistered path groups are rejected so drops never implicitly register new projects.
  assert.equal(folderDropTarget(byKey.get('path:/tmp/scratch')), null);

  // Remote-only folder is rejected for local sessions, accepted only for matching remote root.
  const remoteOnlyFolder = {
    key: 'remote:proj-r',
    pinned: false,
    project: null,
    customGroup: null,
    path: null,
    sessions: [],
    nested: new Set(),
    name: 'RemoteRepo',
    remoteOnly: true,
    checkouts: [{ rootId: 'root-win', projectId: 'win-proj-1', path: 'C:/work/repo' }],
  };
  assert.equal(folderDropTargetForRoot(remoteOnlyFolder, true, 'root-mac'), null);
  assert.equal(folderDropTargetForRoot(remoteOnlyFolder, false, 'root-linux'), null);
  assert.deepEqual(folderDropTargetForRoot(remoteOnlyFolder, false, 'root-win'), {
    groupKey: 'remote:proj-r',
    projectId: 'win-proj-1',
    path: 'C:/work/repo',
    label: 'RemoteRepo',
  });

  // Remote unregistered / unavailable / archived checkouts (projectId: null) and ambiguous
  // multi-checkout same-root folders are rejected.
  assert.equal(
    folderDropTargetForRoot(
      {
        ...remoteOnlyFolder,
        checkouts: [{ rootId: 'root-win', projectId: null, path: 'C:/work/unregistered' }],
      },
      false,
      'root-win',
    ),
    null,
  );
  assert.equal(
    folderDropTargetForRoot(
      {
        ...remoteOnlyFolder,
        checkouts: [
          { rootId: 'root-win', projectId: 'win-proj-1', path: 'C:/work/repo-a' },
          { rootId: 'root-win', projectId: 'win-proj-2', path: 'C:/work/repo-b' },
        ],
      },
      false,
      'root-win',
    ),
    null,
  );

  // Shared multi-computer repo resolves local checkout for local session and remote checkout for remote root.
  const sharedRepo = {
    ...byKey.get('project:proj-a'),
    remoteOnly: false,
    checkouts: [{ rootId: 'root-win', projectId: 'win-alpha', path: 'C:/work/alpha' }],
  };
  assert.deepEqual(folderDropTargetForRoot(sharedRepo, true, 'root-mac'), {
    groupKey: 'project:proj-a',
    projectId: 'proj-a',
    path: '/work/alpha',
    label: 'Alpha',
  });
  assert.deepEqual(folderDropTargetForRoot(sharedRepo, false, 'root-win'), {
    groupKey: 'project:proj-a',
    projectId: 'win-alpha',
    path: 'C:/work/alpha',
    label: 'Alpha',
  });
});

test('groupLogicalProjects clears projectId on archived/unavailable remote projects and upgrades unregistered rows', () => {
  const remoteProjects = new Map([
    [
      'root-win',
      [
        {
          reference: { id: 'win-active' },
          name: 'Active',
          path: 'C:/work/active',
          available: true,
          archived: false,
        },
        {
          reference: { id: 'win-archived' },
          name: 'Archived',
          path: 'C:/work/archived',
          available: true,
          archived: true,
        },
        {
          reference: { id: 'win-offline' },
          name: 'Offline',
          path: 'C:/work/offline',
          available: false,
          archived: false,
        },
      ],
    ],
  ]);
  const rows = [
    {
      ref: { rootId: 'root-win', sessionId: 's-unreg-in-active', kind: 'agent' },
      session: { workspace: { projectId: null, path: 'C:/work/active' } },
    },
    {
      ref: { rootId: 'root-win', sessionId: 's-archived', kind: 'agent' },
      session: { workspace: { projectId: 'win-archived', path: 'C:/work/archived' } },
    },
    {
      ref: { rootId: 'root-win', sessionId: 's-offline', kind: 'agent' },
      session: { workspace: { projectId: 'win-offline', path: 'C:/work/offline' } },
    },
  ];
  const identities = new Map([['root-win C:/work/active', 'github.com/org/active']]);
  const logical = groupLogicalProjects(rows, remoteProjects, identities);
  const toSidebarGroup = (group) => ({
    key: `remote-project:${group.key}`,
    name: group.name,
    pinned: false,
    project: null,
    customGroup: null,
    path: group.checkouts[0]?.path ?? null,
    sessions: [],
    nested: new Set(),
    remoteOnly: true,
    checkouts: group.checkouts,
  });

  const activeGroup = logical.find((g) => g.checkouts.some((c) => c.path === 'C:/work/active'));
  const archivedGroup = logical.find((g) => g.checkouts.some((c) => c.path === 'C:/work/archived'));
  const offlineGroup = logical.find((g) => g.checkouts.some((c) => c.path === 'C:/work/offline'));

  assert.deepEqual(folderDropTargetForRoot(toSidebarGroup(activeGroup), false, 'root-win'), {
    groupKey: `remote-project:${activeGroup.key}`,
    projectId: 'win-active',
    path: 'C:/work/active',
    label: activeGroup.name,
  });
  assert.equal(folderDropTargetForRoot(toSidebarGroup(archivedGroup), false, 'root-win'), null);
  assert.equal(folderDropTargetForRoot(toSidebarGroup(offlineGroup), false, 'root-win'), null);
});

test('canDropSessionOnFolder enforces same-folder, worktree, pinned, path, and lifecycle rules', () => {
  const folderA = { projectId: 'proj-a', path: '/work/alpha' };
  const folderB = { projectId: 'proj-b', path: '/work/beta' };

  const inA = makeSession('s-a', { workspace: { projectId: 'proj-a', path: '/work/alpha' } });
  const inAWorktree = makeSession('s-wt', {
    workspace: { projectId: 'proj-a', path: '/worktrees/alpha-1' },
  });
  const pinnedInA = makeSession('s-pin-a', {
    pinned: true,
    workspace: { projectId: 'proj-a', path: '/work/alpha' },
  });
  const inPathX = makeSession('s-x', { workspace: { projectId: null, path: '/tmp/x' } });
  const unregisteredAtAlpha = makeSession('s-unreg', {
    workspace: { projectId: null, path: '/work/alpha' },
  });
  const archived = makeSession('s-arch', { archived: true });
  const room = makeSession('s-room', { kind: 'room' });

  // Same folder (including managed worktree of the same project) rejects unpinned drop.
  assert.equal(sessionBelongsToFolder(inA, folderA), true);
  assert.equal(sessionBelongsToFolder(inAWorktree, folderA), true);
  assert.equal(canDropSessionOnFolder(inA, folderA, true), false);
  assert.equal(canDropSessionOnFolder(inAWorktree, folderA, true), false);

  // Moving to another registered project folder is allowed when workspace changes are supported.
  assert.equal(canDropSessionOnFolder(inA, folderB, true), true);
  assert.equal(canDropSessionOnFolder(inA, folderB, false), false);
  assert.equal(canDropSessionOnFolder(inPathX, folderA, true), true);

  // Unregistered path session at the same filesystem path can move into the registered project.
  assert.equal(sessionBelongsToFolder(unregisteredAtAlpha, folderA), false);
  assert.equal(canDropSessionOnFolder(unregisteredAtAlpha, folderA, true), true);

  // Pinned session can unpin into its own folder even without workspace change, or move + unpin to another.
  assert.equal(canDropSessionOnFolder(pinnedInA, folderA, false), true);
  assert.equal(canDropSessionOnFolder(pinnedInA, folderB, true), true);
  assert.equal(canDropSessionOnFolder(pinnedInA, folderB, false), false);

  // Archived sessions and rooms are never droppable onto folders.
  assert.equal(canDropSessionOnFolder(archived, folderB, true), false);
  assert.equal(canDropSessionOnFolder(room, folderB, true), false);
});
