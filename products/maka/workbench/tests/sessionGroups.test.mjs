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
  desktopSidebarGroups,
  mergeGroupedSessions,
  projectSessionLimit,
  projectUnreadSessions,
  withinLimit,
} from '../app/conversationGroups.ts';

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
