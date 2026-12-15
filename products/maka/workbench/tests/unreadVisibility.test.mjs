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
  mergeUnreadSessions,
  projectSessionLimit,
  projectUnreadSessions,
  withinLimit,
} from '../app/conversationGroups.ts';
import { collectUnread } from '../app/unread.ts';

function makeProject(id, name = id) {
  return { reference: { id }, archived: false, name };
}

function makeSession(id, overrides = {}) {
  return {
    id,
    parentSessionId: null,
    pinned: false,
    archived: false,
    hasUnread: false,
    workspace: { projectId: 'proj-1', path: '/work/proj-1' },
    ...overrides,
  };
}

test('collectUnread aligns badge count with non-archived sessions and Bot outbox', () => {
  const sessions = [
    makeSession('s-1', { hasUnread: true }),
    makeSession('s-2', { hasUnread: false }),
    makeSession('s-archived', { archived: true, hasUnread: true }),
    makeSession('s-bot', { hasUnread: true }),
  ];

  const withBotUnread = collectUnread(sessions, {
    isBot: true,
    sessionId: 's-bot',
    through: 5,
    readThrough: 3,
  });
  assert.equal(withBotUnread.count, 2);
  assert.deepEqual(
    withBotUnread.sessions.map((s) => s.id),
    ['s-1'],
  );
  assert.deepEqual(withBotUnread.bot, { sessionId: 's-bot', through: 5 });

  const botRead = collectUnread(sessions, {
    isBot: true,
    sessionId: 's-bot',
    through: 5,
    readThrough: 5,
  });
  assert.equal(botRead.count, 1);
  assert.equal(botRead.bot, null);
});

test('withinLimit keeps unread sessions past the project fold visible along with nested children', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const sessions = Array.from({ length: 10 }, (_, index) =>
    makeSession(`s-${index + 1}`, { hasUnread: index === 7 || index === 9 }),
  );
  const bubbles = [
    {
      id: 'child-8',
      parentSessionId: 's-8',
      pinned: false,
      archived: false,
    },
  ];
  const [group] = desktopSidebarGroups(sessions, projects, bubbles, {
    mode: 'project',
    withEmpty: false,
    attachBubbles: true,
  });
  const keep = new Set(['s-8', 's-10']);

  const shown = withinLimit(group, group.sessions, projectSessionLimit(group), keep);
  assert.deepEqual(shown, ['s-1', 's-2', 's-3', 's-4', 's-5', 's-6', 's-8', 'child-8', 's-10']);
  assert.equal(group.sessions.length - shown.length, 2);
});

test('withinLimit leaves zero hidden rows when all overflow rows are unread', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const sessions = Array.from({ length: 8 }, (_, index) =>
    makeSession(`s-${index + 1}`, { hasUnread: index >= 6 }),
  );
  const [group] = desktopSidebarGroups(sessions, projects, [], {
    mode: 'project',
    withEmpty: false,
    attachBubbles: false,
  });

  const shown = withinLimit(
    group,
    group.sessions,
    projectSessionLimit(group),
    new Set(['s-7', 's-8']),
  );
  assert.equal(shown.length, group.sessions.length);
});

test('browserOrder steps through unread rows above the fold but still skips collapsed groups', () => {
  const projects = [makeProject('proj-1', 'Maka'), makeProject('proj-2', 'Other')];
  const sessions = [
    ...Array.from({ length: 8 }, (_, index) => makeSession(`a-${index + 1}`)),
    makeSession('b-1', { workspace: { projectId: 'proj-2', path: '/work/proj-2' } }),
  ];
  const groups = desktopSidebarGroups(sessions, projects, [], {
    mode: 'project',
    withEmpty: false,
    attachBubbles: false,
  });
  const unread = new Set(['a-8', 'b-1']);

  assert.deepEqual(browserOrder(groups, new Set(), 'a-1', new Set(), unread), [
    'a-1',
    'a-2',
    'a-3',
    'a-4',
    'a-5',
    'a-6',
    'a-8',
    'b-1',
  ]);
  assert.deepEqual(browserOrder(groups, new Set(['project:proj-1']), 'b-1', new Set(), unread), [
    'b-1',
  ]);
});

test('mergeUnreadSessions appends off-page unread sessions without duplicating loaded rows', () => {
  const loaded = [makeSession('s-1'), makeSession('s-2', { hasUnread: true })];
  const unread = [
    makeSession('s-2', { hasUnread: true }),
    makeSession('s-old-unread', { hasUnread: true }),
  ];

  const merged = mergeUnreadSessions(loaded, unread);
  assert.deepEqual(
    merged.map((s) => s.id),
    ['s-1', 's-2', 's-old-unread'],
  );
  assert.equal(mergeUnreadSessions(loaded, [makeSession('s-2')]), loaded);
});

test('withinLimit surfaces an older parent when its nested waiting child is unread without unnesting it', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const sessions = Array.from({ length: 8 }, (_, index) => makeSession(`s-${index + 1}`));
  const bubbles = [
    {
      id: 'child-8',
      parentSessionId: 's-8',
      pinned: false,
      archived: false,
    },
  ];
  const [group] = desktopSidebarGroups(sessions, projects, bubbles, {
    mode: 'project',
    withEmpty: false,
    attachBubbles: true,
  });

  assert.equal(group.nested.has('child-8'), true);
  const shown = withinLimit(
    group,
    group.sessions,
    projectSessionLimit(group),
    new Set(['child-8']),
  );
  assert.deepEqual(shown, ['s-1', 's-2', 's-3', 's-4', 's-5', 's-6', 's-8', 'child-8']);
});

test('projectUnreadSessions includes pinned unread sessions owned by the project and respects path groups', () => {
  const projects = [makeProject('proj-1', 'Maka'), makeProject('proj-2', 'Other')];
  const sessions = [
    makeSession('p1-pinned', {
      pinned: true,
      hasUnread: true,
      tailMessageId: 'm-1',
      workspace: { projectId: 'proj-1', path: '/work/proj-1' },
    }),
    makeSession('p1-regular', {
      hasUnread: true,
      tailMessageId: 'm-2',
      workspace: { projectId: 'proj-1', path: '/work/proj-1' },
    }),
    makeSession('p1-no-tail', {
      hasUnread: true,
      tailMessageId: null,
      workspace: { projectId: 'proj-1', path: '/work/proj-1' },
    }),
    makeSession('p2-unread', {
      hasUnread: true,
      tailMessageId: 'm-3',
      workspace: { projectId: 'proj-2', path: '/work/proj-2' },
    }),
    makeSession('path-unread', {
      hasUnread: true,
      tailMessageId: 'm-4',
      workspace: { projectId: null, path: '/work/scratch' },
    }),
  ];
  const crossProjectChild = makeSession('p2-child-under-p1', {
    parentSessionId: 'p1-regular',
    hasUnread: true,
    tailMessageId: 'm-5',
    workspace: { projectId: 'proj-2', path: '/work/proj-2' },
  });
  const groups = desktopSidebarGroups(sessions, projects, [crossProjectChild], {
    mode: 'project',
    withEmpty: false,
    attachBubbles: true,
  });
  const proj1Group = groups.find((g) => g.key === 'project:proj-1');
  const proj2Group = groups.find((g) => g.key === 'project:proj-2');
  const pathGroup = groups.find((g) => g.key === 'path:/work/scratch');
  const allCandidates = [...sessions, crossProjectChild];

  assert.equal(proj1Group.nested.has('p2-child-under-p1'), true);
  assert.deepEqual(
    projectUnreadSessions(proj1Group, allCandidates).map((s) => s.id),
    ['p1-pinned', 'p1-regular'],
  );
  assert.deepEqual(
    projectUnreadSessions(proj2Group, allCandidates).map((s) => s.id),
    ['p2-unread', 'p2-child-under-p1'],
  );
  assert.deepEqual(
    projectUnreadSessions(pathGroup, allCandidates).map((s) => s.id),
    ['path-unread'],
  );
});

test('collectUnread excludes Bot session using fallback identity while Bot outbox stream is null', () => {
  const sessions = [
    makeSession('s-bot', { hasUnread: true }),
    makeSession('s-user', { hasUnread: true }),
  ];
  const summary = collectUnread(sessions, {
    isBot: false,
    sessionId: 's-bot',
    through: 0,
    readThrough: 0,
  });
  assert.equal(summary.count, 1);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['s-user'],
  );
  assert.equal(summary.bot, null);
});

test('collectUnread excludes MakaBot child and grandchild workers while keeping regular nested children', () => {
  const sessions = [
    makeSession('s-bot', { hasUnread: true }),
    makeSession('w-direct', {
      parentSessionId: 's-bot',
      ancestorIds: ['s-bot'],
      hasUnread: true,
    }),
    makeSession('w-grandchild', {
      parentSessionId: 'w-direct',
      ancestorIds: ['w-direct', 's-bot'],
      hasUnread: true,
    }),
    makeSession('u-root', { hasUnread: false }),
    makeSession('u-child', {
      parentSessionId: 'u-root',
      ancestorIds: ['u-root'],
      hasUnread: true,
    }),
    makeSession('u-grandchild', {
      parentSessionId: 'u-child',
      ancestorIds: ['u-child', 'u-root'],
      hasUnread: true,
    }),
    makeSession('u-archived-child', {
      parentSessionId: 'u-root',
      ancestorIds: ['u-root'],
      archived: true,
      hasUnread: true,
    }),
  ];

  const withBotUnread = collectUnread(sessions, {
    isBot: true,
    sessionId: 's-bot',
    through: 4,
    readThrough: 2,
  });
  assert.equal(withBotUnread.count, 3);
  assert.deepEqual(
    withBotUnread.sessions.map((s) => s.id),
    ['u-child', 'u-grandchild'],
  );
  assert.deepEqual(withBotUnread.bot, { sessionId: 's-bot', through: 4 });

  const withBotRead = collectUnread(sessions, {
    isBot: true,
    sessionId: 's-bot',
    through: 4,
    readThrough: 4,
  });
  assert.equal(withBotRead.count, 2);
  assert.deepEqual(
    withBotRead.sessions.map((s) => s.id),
    ['u-child', 'u-grandchild'],
  );
  assert.equal(withBotRead.bot, null);
});

test('collectUnread excludes Bot direct and multi-hop workers even when Bot itself is absent from sessions', () => {
  // Bot session 's-bot' is absent from the snapshot (e.g. active_or_unread only
  // returns active/unread workers while Bot itself is idle).
  const sessions = [
    makeSession('w-direct-no-ancestors', {
      parentSessionId: 's-bot',
      hasUnread: true,
    }),
    makeSession('w-mid-read', {
      parentSessionId: 's-bot',
      hasUnread: false,
    }),
    makeSession('w-grandchild-via-parents', {
      parentSessionId: 'w-mid-read',
      hasUnread: true,
    }),
    makeSession('w-mid-archived', {
      parentSessionId: 's-bot',
      archived: true,
      hasUnread: false,
    }),
    makeSession('w-grandchild-via-archived-parent', {
      parentSessionId: 'w-mid-archived',
      hasUnread: true,
    }),
    makeSession('w-orphan-grandchild-via-ancestors', {
      parentSessionId: 'w-evicted-parent',
      ancestorIds: ['w-evicted-parent', 's-bot'],
      hasUnread: true,
    }),
    makeSession('u-orphan-child', {
      parentSessionId: 'u-evicted-root',
      hasUnread: true,
    }),
  ];

  const summary = collectUnread(sessions, {
    isBot: false,
    sessionId: 's-bot',
    through: 0,
    readThrough: 0,
  });
  assert.equal(summary.count, 1);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['u-orphan-child'],
  );
  assert.equal(summary.bot, null);
});

test('collectUnread guards against cyclic parentSessionId references without infinite loops', () => {
  const sessions = [
    makeSession('cycle-self', {
      parentSessionId: 'cycle-self',
      hasUnread: true,
    }),
    makeSession('cycle-a', {
      parentSessionId: 'cycle-b',
      hasUnread: true,
    }),
    makeSession('cycle-b', {
      parentSessionId: 'cycle-a',
      hasUnread: true,
    }),
    makeSession('w-bot-child', {
      parentSessionId: 's-bot',
      hasUnread: true,
    }),
  ];

  const summary = collectUnread(sessions, {
    isBot: true,
    sessionId: 's-bot',
    through: 1,
    readThrough: 1,
  });
  assert.equal(summary.count, 3);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['cycle-self', 'cycle-a', 'cycle-b'],
  );
});

test('collectUnread keeps all non-archived unread sessions when bot identity is unavailable', () => {
  const sessions = [
    makeSession('s-1', { parentSessionId: 'parent-1', hasUnread: true }),
    makeSession('s-archived', { archived: true, hasUnread: true }),
  ];

  assert.deepEqual(
    collectUnread(sessions, null).sessions.map((s) => s.id),
    ['s-1'],
  );
  assert.deepEqual(
    collectUnread(sessions, {
      isBot: false,
      sessionId: '',
      through: 0,
      readThrough: 0,
    }).sessions.map((s) => s.id),
    ['s-1'],
  );
});
