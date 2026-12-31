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
  selectBubbledChildren,
  projectSessionLimit,
  projectUnreadSessions,
  withinLimit,
} from '../app/conversationGroups.ts';
import { collectUnread, filterNotificationSessions } from '../app/unread.ts';
import { workspaceSessions } from '../app/sessionNesting.ts';
import { indexWorkMembers } from '../app/bakaWorkbenchCore.ts';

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

test('room agents stay reachable in Needs you without adding chats or unread badges', () => {
  const homeRoom = { kind: 'local', roomSessionId: 'room' };
  const sessions = [
    makeSession('local', { homeRoom, groupId: 'group' }),
    makeSession('guest', { homeRoom: { kind: 'joined', membershipId: 'membership' } }),
    makeSession('pinned', { homeRoom, pinned: true }),
    makeSession('existing'),
    makeSession('revoked', { homeRoom: null }),
  ].map((s) => ({ ...s, activity: 'waiting', hasUnread: true, tailMessageId: 'message' }));
  const ids = (rows) => rows.map((s) => s.id);
  assert.deepEqual(ids(workspaceSessions(sessions, null, 'all', true)), [
    'pinned',
    'existing',
    'revoked',
  ]);
  assert.deepEqual(ids(workspaceSessions(sessions, null, 'needs_you', true)), [
    'local',
    'guest',
    'pinned',
    'existing',
    'revoked',
  ]);
  const unread = collectUnread(sessions, null);
  assert.equal(unread.count, 3);
  assert.deepEqual(ids(unread.sessions), ['pinned', 'existing', 'revoked']);
});

test('only waiting room members notify while hidden chats stay out of badges and projects', () => {
  const baka = { isBaka: true, sessionId: 'baka', through: 1, readThrough: 1 };
  const workers = indexWorkMembers({
    items: [
      {
        mode: 'delegated',
        members: [{ rootId: 'local', sessionId: 'remote-worker', adopted: false, archived: false }],
      },
    ],
  }).native.get('local');
  const chat = makeSession('chat');
  const room = makeSession('room', { kind: 'room', unreadCount: 2 });
  const member = makeSession('member', {
    homeRoom: { kind: 'local', roomSessionId: 'room' },
    activity: 'idle',
  });
  const worker = makeSession('remote-worker', { activity: 'idle' });
  const incoming = [member, worker, room, chat].map((session) => ({
    ...session,
    hasUnread: true,
    tailMessageId: 'new',
  }));
  for (const activity of ['idle', 'working', 'waiting']) {
    const hidden = incoming.slice(0, 2).map((row) => ({ ...row, activity }));
    assert.equal(collectUnread(hidden, baka, workers).count, 0);
    assert.deepEqual(
      filterNotificationSessions(hidden, 'baka', workers).map((s) => s.id),
      activity === 'waiting' ? ['member'] : [],
    );
  }
  const summary = collectUnread(incoming, baka, workers);
  assert.equal(summary.count, 2);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['room', 'chat'],
  );
  assert.equal(summary.sessions[0].unreadCount, 2);
  assert.deepEqual(
    filterNotificationSessions(incoming, 'baka', workers).map((s) => s.id),
    ['room', 'chat'],
  );
  const bubbles = selectBubbledChildren(
    [{ ...incoming[1], parentSessionId: 'chat', activity: 'waiting' }],
    [chat],
    'baka',
    null,
    workers,
  );
  const rows = workspaceSessions(
    mergeUnreadSessions([chat], summary.sessions, bubbles),
    'baka',
    'all',
    true,
    workers,
  );
  const [project] = desktopSidebarGroups(rows, [makeProject('proj-1')], bubbles, {
    mode: 'project',
    withEmpty: false,
    attachBubbles: true,
  });
  assert.deepEqual(project.sessions, ['chat']);
  assert.deepEqual(
    projectUnreadSessions(project, rows).map((s) => s.id),
    ['chat'],
  );
});

test('collectUnread aligns badge count with non-archived sessions and Baka outbox', () => {
  const sessions = [
    makeSession('s-1', { hasUnread: true }),
    makeSession('s-2', { hasUnread: false }),
    makeSession('s-archived', { archived: true, hasUnread: true }),
    makeSession('s-baka', { hasUnread: true }),
  ];

  const withBakaUnread = collectUnread(sessions, {
    isBaka: true,
    sessionId: 's-baka',
    through: 5,
    readThrough: 3,
  });
  assert.equal(withBakaUnread.count, 2);
  assert.deepEqual(
    withBakaUnread.sessions.map((s) => s.id),
    ['s-1'],
  );
  assert.deepEqual(withBakaUnread.baka, { sessionId: 's-baka', through: 5 });

  const bakaRead = collectUnread(sessions, {
    isBaka: true,
    sessionId: 's-baka',
    through: 5,
    readThrough: 5,
  });
  assert.equal(bakaRead.count, 1);
  assert.equal(bakaRead.baka, null);
});

test('muted Rooms keep unread visibility and the notification baseline without adding to the badge count', () => {
  const sessions = [
    makeSession('s-room-muted', {
      hasUnread: true,
      tailMessageId: 'm-1',
      unreadCount: 5,
      muted: true,
      activity: 'idle',
    }),
    makeSession('s-chat', {
      hasUnread: true,
      tailMessageId: 'm-2',
      activity: 'idle',
    }),
  ];

  const candidates = filterNotificationSessions(sessions, null);
  assert.deepEqual(
    candidates.map((s) => s.id),
    ['s-room-muted', 's-chat'],
  );
  assert.equal(candidates[0].muted, true);
  const summary = collectUnread(sessions, null);
  assert.equal(summary.count, 1);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['s-room-muted', 's-chat'],
  );
});

test('mergeUnreadSessions keeps Rooms out of the conversation list', () => {
  const loaded = [makeSession('s-loaded')];
  const unread = [
    makeSession('s-room', { kind: 'room', hasUnread: true, unreadCount: 3 }),
    makeSession('s-room-muted', { kind: 'room', hasUnread: true, unreadCount: 2, muted: true }),
    makeSession('s-offpage', { hasUnread: true }),
  ];
  const merged = mergeUnreadSessions(loaded, unread);
  assert.deepEqual(
    merged.map((s) => s.id),
    ['s-loaded', 's-offpage'],
  );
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
  assert.deepEqual(shown, ['s-1', 's-2', 's-3', 's-4', 's-5', 's-8', 'child-8', 's-10']);
  assert.equal(group.sessions.length - shown.length, 3);
});

test('withinLimit leaves zero hidden rows when all overflow rows are unread', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const sessions = Array.from({ length: 8 }, (_, index) =>
    makeSession(`s-${index + 1}`, { hasUnread: index >= 5 }),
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
    new Set(['s-6', 's-7', 's-8']),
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
  assert.deepEqual(shown, ['s-1', 's-2', 's-3', 's-4', 's-5', 's-8', 'child-8']);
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

test('collectUnread excludes Baka session using fallback identity while Baka outbox stream is null', () => {
  const sessions = [
    makeSession('s-baka', { hasUnread: true }),
    makeSession('s-user', { hasUnread: true }),
  ];
  const summary = collectUnread(sessions, {
    isBaka: false,
    sessionId: 's-baka',
    through: 0,
    readThrough: 0,
  });
  assert.equal(summary.count, 1);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['s-user'],
  );
  assert.equal(summary.baka, null);
});

test('filterNotificationSessions and collectUnread silence Baka descendants and ordinary unpinned children', () => {
  const sessions = [
    makeSession('s-baka', { activity: 'idle', hasUnread: true }),
    makeSession('taken', { parentSessionId: 's-baka', bakaChat: true, hasUnread: true }),
    makeSession('former-worker', {
      parentSessionId: 'old',
      bakaChat: false,
      pinned: true,
      hasUnread: true,
    }),
    makeSession('baka-worker', { parentSessionId: 's-baka', activity: 'waiting', hasUnread: true }),
    makeSession('baka-grandchild', {
      parentSessionId: 'baka-worker',
      ancestorIds: ['baka-worker', 's-baka'],
      activity: 'idle',
      hasUnread: true,
    }),
    makeSession('s-root', { activity: 'working', hasUnread: true }),
    makeSession('child-done', { parentSessionId: 's-root', activity: 'idle', hasUnread: true }),
    makeSession('child-waiting', {
      parentSessionId: 's-root',
      activity: 'waiting',
      hasUnread: true,
    }),
    makeSession('child-grouped', {
      parentSessionId: 's-root',
      groupId: 'g-1',
      activity: 'idle',
      hasUnread: true,
    }),
    makeSession('child-pinned', {
      parentSessionId: 's-root',
      pinned: true,
      activity: 'idle',
      hasUnread: true,
    }),
  ];

  assert.deepEqual(
    filterNotificationSessions(sessions, 's-baka').map((s) => s.id),
    ['taken', 's-root', 'child-waiting', 'child-pinned'],
  );
  const summary = collectUnread(sessions, {
    isBaka: true,
    sessionId: 's-baka',
    through: 4,
    readThrough: 2,
  });
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['taken', 's-root', 'child-waiting', 'child-grouped', 'child-pinned'],
  );
  assert.deepEqual(summary.baka, { sessionId: 's-baka', through: 4 });
});

test('collectUnread excludes sessions with explicit null or empty tailMessageId', () => {
  const sessions = [
    makeSession('s-clearable', { hasUnread: true, tailMessageId: 'm-1' }),
    makeSession('s-null-tail', { hasUnread: true, tailMessageId: null }),
    makeSession('s-empty-tail', { hasUnread: true, tailMessageId: '' }),
  ];

  const summary = collectUnread(sessions, null);
  assert.equal(summary.count, 1);
  assert.deepEqual(
    summary.sessions.map((s) => s.id),
    ['s-clearable'],
  );
});

test('every session counted by collectUnread surfaces in Time, Project, and Group sidebar views', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const customGroups = [{ id: 'g-1', name: 'Ops' }];

  const loadedRoots = [makeSession('root-visible', { hasUnread: false, tailMessageId: 'm-0' })];
  const activeOrUnread = [
    makeSession('root-visible', { hasUnread: false, tailMessageId: 'm-0' }),
    makeSession('root-offpage', { hasUnread: true, tailMessageId: 'm-1' }),
    makeSession('child-grouped', {
      parentSessionId: 'root-offpage',
      groupId: 'g-1',
      activity: 'idle',
      hasUnread: true,
      tailMessageId: 'm-2',
    }),
    makeSession('child-waiting-visible-parent', {
      parentSessionId: 'root-visible',
      activity: 'waiting',
      hasUnread: true,
      tailMessageId: 'm-3',
    }),
    makeSession('child-waiting-offpage-parent', {
      parentSessionId: 'root-missing',
      activity: 'waiting',
      hasUnread: true,
      tailMessageId: 'm-4',
    }),
    makeSession('grandchild-waiting', {
      parentSessionId: 'child-waiting-offpage-parent',
      ancestorIds: ['child-waiting-offpage-parent', 'root-missing'],
      activity: 'waiting',
      hasUnread: true,
      tailMessageId: 'm-5',
    }),
    makeSession('child-pinned', {
      parentSessionId: 'root-missing',
      pinned: true,
      activity: 'idle',
      hasUnread: true,
      tailMessageId: 'm-6',
    }),
  ];

  const summary = collectUnread(activeOrUnread, null);
  const expectedIds = summary.sessions.map((s) => s.id).sort();
  assert.deepEqual(expectedIds, [
    'child-grouped',
    'child-pinned',
    'child-waiting-offpage-parent',
    'child-waiting-visible-parent',
    'grandchild-waiting',
    'root-offpage',
  ]);

  const bubbles = activeOrUnread.filter(
    (s) => s.parentSessionId !== null && s.activity === 'waiting',
  );
  const merged = mergeUnreadSessions(loadedRoots, summary.sessions, bubbles);

  // Waiting child with visible parent stays deferred to attachBubbledChildren, while
  // grouped child and off-page waiting child are promoted into top-level rows.
  assert.equal(
    merged.some((s) => s.id === 'child-waiting-visible-parent'),
    false,
  );
  assert.equal(
    merged.some((s) => s.id === 'child-grouped'),
    true,
  );
  assert.equal(
    merged.some((s) => s.id === 'child-waiting-offpage-parent'),
    true,
  );
  assert.equal(
    merged.some((s) => s.id === 'grandchild-waiting'),
    false,
  );

  for (const mode of ['time', 'project', 'group']) {
    const groups = desktopSidebarGroups(merged, projects, bubbles, {
      mode,
      customGroups,
      withEmpty: false,
      attachBubbles: true,
    });
    const rendered = groups.flatMap((group) => group.sessions);
    const renderedIds = new Set(rendered);
    assert.equal(renderedIds.size, rendered.length, `expected no duplicate rows in ${mode} mode`);
    for (const id of expectedIds) {
      assert.equal(renderedIds.has(id), true, `expected ${id} to render in ${mode} mode`);
    }
    const hostGroup = groups.find((group) => group.sessions.includes('root-visible'));
    assert.equal(hostGroup?.nested.has('child-waiting-visible-parent'), true);
    const promotedHost = groups.find((group) =>
      group.sessions.includes('child-waiting-offpage-parent'),
    );
    assert.equal(promotedHost?.nested.has('grandchild-waiting'), true);
  }

  // Without bubbles (e.g. terminal idiom or before waitingChildren syncs), waiting children still surface.
  const withoutBubbles = mergeUnreadSessions(loadedRoots, summary.sessions, []);
  for (const id of expectedIds) {
    assert.equal(
      withoutBubbles.some((s) => s.id === id),
      true,
      `expected ${id} to surface without bubbles`,
    );
  }
});

test('mergeUnreadSessions upgrades stale loaded rows to unread in-place without reordering', () => {
  const loaded = [
    makeSession('s-1', { hasUnread: false, tailMessageId: 'm-1' }),
    makeSession('s-2', { hasUnread: false, tailMessageId: 'm-2' }),
  ];
  const unread = [makeSession('s-1', { hasUnread: true, tailMessageId: 'm-1b' })];

  const merged = mergeUnreadSessions(loaded, unread);
  assert.deepEqual(
    merged.map((s) => s.id),
    ['s-1', 's-2'],
  );
  assert.equal(merged[0].hasUnread, true);
  assert.equal(merged[0].tailMessageId, 'm-1b');
});

test('mergeUnreadSessions never drops a waiting child when bubble snapshot is stale pinned or archived', () => {
  const projects = [makeProject('proj-1', 'Maka')];
  const loadedRoots = [makeSession('root-visible', { hasUnread: false, tailMessageId: 'm-0' })];
  const unpinnedWaiting = makeSession('child-unpinned-waiting', {
    parentSessionId: 'root-visible',
    pinned: false,
    archived: false,
    activity: 'waiting',
    hasUnread: true,
    tailMessageId: 'm-1',
  });
  const staleBubbles = [
    {
      id: 'child-unpinned-waiting',
      parentSessionId: 'root-visible',
      pinned: true,
      archived: false,
    },
  ];

  const merged = mergeUnreadSessions(loadedRoots, [unpinnedWaiting], staleBubbles);
  assert.equal(
    merged.some((s) => s.id === 'child-unpinned-waiting'),
    true,
  );
  for (const mode of ['time', 'project', 'group']) {
    const groups = desktopSidebarGroups(merged, projects, staleBubbles, {
      mode,
      customGroups: [],
      withEmpty: false,
      attachBubbles: true,
    });
    const rendered = groups.flatMap((group) => group.sessions);
    assert.equal(
      rendered.filter((id) => id === 'child-unpinned-waiting').length,
      1,
      `expected child-unpinned-waiting exactly once in ${mode} mode`,
    );
  }
});
