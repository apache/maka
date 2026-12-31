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

import test from 'node:test';
import { bakaCapsuleLayout } from '../app/bakaCapsuleLayout.ts';
import { workbenchAvatar, bakaAvatarStatusKey } from '../app/bakaAvatarState.ts';
import {
  browserOrder,
  mergeBakaChildren,
  mergeGroupedSessions,
  desktopSidebarGroups,
} from '../app/conversationGroups.ts';
import { mergeCatalogHeads, runtimeAdmission, sessionKey } from '../app/scopedRoots.ts';
import { workspaceSessions } from '../app/sessionNesting.ts';
import assert from 'node:assert/strict';
import {
  allocateSidebarSectionHeights,
  BOARD_WORK_BUCKETS,
  buildSidebarWorkRows,
  buildWorkListModel,
  canHandOff,
  defaultCollapsedBoardWorkBuckets,
  groupSidebarWork,
  groupWorkItems,
  indexWorkMembers,
  observeBakaStream,
  sameSession,
  selectedBakaRoot,
  shouldOpenBaka,
  toggleWorkBucket,
  distinctWorkItemPreview,
  workItemPreview,
  workItemsOn,
  workItemTooltip,
  workMember,
} from '../app/bakaWorkbenchCore.ts';

test('a notification selects the Baka on its own computer once its catalog arrives', () => {
  const sessions = new Map([['desk', 'inbox']]);
  const sessionOn = (root) => sessions.get(root) ?? null;
  const target = { rootId: 'lab', sessionId: 'inbox', kind: 'agent' };
  assert.equal(selectedBakaRoot(target, sessionOn), null);
  sessions.set('lab', 'inbox');
  assert.equal(selectedBakaRoot(target, sessionOn), 'lab');
  assert.equal(selectedBakaRoot({ ...target, sessionId: 'worker' }, sessionOn), null);
  assert.equal(selectedBakaRoot({ ...target, kind: 'room' }, sessionOn), null);
  assert.equal(selectedBakaRoot(null, sessionOn), null);
});

test('Baka reserves the whole capsule for reading targets on the selected computer', () => {
  const computers = [{ rootId: 'desk', name: 'Desktop', online: true }];
  const work = {
    computers: () => computers,
    desktopCapsule: () => false,
    appearance: (rootId) => ({ showCapsuleAvatar: rootId === 'desk' }),
  };
  const bounds = (rootId) => {
    const layout = bakaCapsuleLayout(work, rootId);
    return [layout.top + layout.height, layout.inset];
  };
  assert.deepEqual(bounds('desk'), [76, 82]);
  const menu = bakaCapsuleLayout({ ...work, desktopCapsule: () => true }, 'desk');
  assert.equal(menu.showAvatar, false);
  assert.deepEqual([menu.top + menu.height, menu.inset], [44, 50]);
  computers.push({ rootId: 'lab', name: 'Laptop', online: false });
  assert.deepEqual(bounds('desk'), [84, 90]);
  assert.deepEqual(bounds('lab'), [54, 60]);
  computers.shift();
  assert.deepEqual(bounds('lab'), [44, 50]);
});

test('desktop startup respects session targets, explicit restores and WSL launches', () => {
  assert.equal(shouldOpenBaka(true, undefined, null, null), true);
  assert.equal(shouldOpenBaka(false, undefined, null, null), false);
  assert.equal(shouldOpenBaka(true, { kind: 'room' }, null, null), false);
  assert.equal(shouldOpenBaka(true, { kind: 'agent' }, null, null), false);
  assert.equal(shouldOpenBaka(true, undefined, 'one', null), false);
  assert.equal(shouldOpenBaka(true, undefined, null, 'linux'), false);
});

test('handoff needs a live member, including in a partially archived group', () => {
  const archived = { archived: true, adopted: false };
  const live = { rootId: 'desk', archived: false, adopted: true };
  const offline = { ...live, rootId: 'lab' };
  const online = (root) => root === 'desk';
  assert.equal(canHandOff({ members: [] }, online), false);
  assert.equal(canHandOff({ members: [archived] }, online), false);
  assert.equal(canHandOff({ members: [archived, live] }, online), true);
  assert.equal(canHandOff({ members: [live, offline] }, online), false);
});

test('opening a group remembers only surviving members, then prefers attention, activity and recency', () => {
  const members = [
    { sessionId: 'idle', updatedAt: 400 },
    { sessionId: 'old', updatedAt: 100 },
    { sessionId: 'working', working: true, updatedAt: 200 },
    { sessionId: 'waiting', waiting: true, updatedAt: 50 },
    { sessionId: 'failed', failed: true, updatedAt: 70 },
  ].map((m) => ({ rootId: 'desk', ...m }));
  const ref = (sessionId) => ({ rootId: 'desk', sessionId, kind: 'agent' });
  assert.deepEqual(workMember({ members }, ref('idle')), ref('idle'));
  assert.deepEqual(workMember({ members }, ref('removed')), ref('failed'));
  assert.deepEqual(workMember({ members: members.slice(0, 4) }), ref('waiting'));
  assert.deepEqual(workMember({ members: members.slice(0, 3) }), ref('working'));
  assert.deepEqual(workMember({ members: members.slice(0, 2) }), ref('idle'));
  assert.equal(workMember({ members: [] }), null);
});

test('a computer filter keeps a mixed task intact and never opens its offline twin', () => {
  const local = { rootId: 'desk', sessionId: 'same', kind: 'agent' };
  const remote = { rootId: 'box', sessionId: 'same', kind: 'agent' };
  const group = {
    id: 'opaque:/?',
    members: [{ ...remote, waiting: true }, local],
  };
  const plan = { id: 'plan', members: [] };
  const localOnly = { id: 'desk', members: [local] };
  const items = [plan, group, localOnly];
  assert.deepEqual(workItemsOn(items, 'box', 'desk'), [group]);
  assert.deepEqual(workItemsOn(items, 'desk', 'desk'), [plan, group, localOnly]);
  assert.deepEqual(workItemsOn(items, null, 'desk'), items);
  assert.deepEqual(workMember(group), remote);
  assert.deepEqual(workMember(group, local), local);
  assert.deepEqual(
    workMember(group, remote, (m) => m.rootId === 'desk'),
    local,
  );
  assert.equal(
    workMember(group, local, () => false),
    null,
  );
  assert.equal(sameSession(local, remote), false);
  assert.equal(sameSession(remote, { ...remote }), true);
  const index = indexWorkMembers({ items: [group] });
  assert.equal(index.managed.size, 2);
  assert.deepEqual([...index.native.get('desk')], ['same']);
  assert.deepEqual([...index.native.get('box')], ['same']);
  const withArchived = indexWorkMembers({
    items: [
      {
        ...group,
        members: [
          ...group.members,
          { rootId: 'desk', sessionId: 'done-worker', adopted: false, archived: true },
        ],
      },
    ],
  });
  assert.equal(withArchived.managed.size, 3);
  assert.deepEqual([...withArchived.native.get('desk')], ['same']);
});

test('the board lists every bucket without a cap and holds slots stably on hover', () => {
  const first = { id: 'a', bucket: 'needs_you' };
  const middle = { id: 'b', bucket: 'needs_you' };
  const running = { id: 'd', bucket: 'in_progress' };
  const done = { id: 'e', bucket: 'done' };
  const initial = groupWorkItems([first, middle, running, done]);
  assert.deepEqual(initial.counts, { needs_you: 2, in_progress: 1, done: 1 });

  const open = buildWorkListModel(initial, BOARD_WORK_BUCKETS, new Set(['done']));
  assert.deepEqual(
    open.rows.map((row) => row.key),
    [
      'header:needs_you',
      'item:needs_you:a',
      'item:needs_you:b',
      'header:in_progress',
      'item:in_progress:d',
      'header:done',
    ],
  );
  assert.deepEqual(open.stickyHeaderIndices, [0, 3, 5]);

  const movedFirst = { ...first, bucket: 'in_progress' };
  const incoming = { id: 'f', bucket: 'needs_you' };
  const held = groupWorkItems([movedFirst, running, incoming, done], initial);
  assert.deepEqual(held.slots.needs_you, [
    { kind: 'placeholder', previous: first },
    { kind: 'placeholder', previous: middle },
  ]);
  assert.deepEqual(held.slots.in_progress, [{ kind: 'item', item: running }]);
  assert.deepEqual(held.counts, { needs_you: 1, in_progress: 2, done: 1 });

  const heldModel = buildWorkListModel(held, BOARD_WORK_BUCKETS, new Set(['done']));
  assert.deepEqual(
    heldModel.rows.map((row) => row.key),
    ['header:in_progress', 'item:in_progress:d', 'header:done'],
  );
  const cleared = groupWorkItems([done], held);
  const board = buildWorkListModel(cleared, BOARD_WORK_BUCKETS, defaultCollapsedBoardWorkBuckets());
  assert.deepEqual(
    board.rows.map((row) => row.key),
    ['header:done'],
  );
  assert.deepEqual(board.stickyHeaderIndices, [0]);

  const released = groupWorkItems([movedFirst, running, incoming, done]);
  assert.deepEqual(
    released.slots.needs_you.map((slot) => (slot.kind === 'item' ? slot.item.id : null)),
    ['f'],
  );
  assert.deepEqual(
    released.slots.in_progress.map((slot) => (slot.kind === 'item' ? slot.item.id : null)),
    ['a', 'd'],
  );

  const many = Array.from({ length: 1200 }, (_, i) => ({ id: `t-${i}`, bucket: 'in_progress' }));
  const manyInitial = groupWorkItems(many);
  const manyHeld = groupWorkItems(many.slice(1), manyInitial);
  assert.deepEqual(manyHeld.slots.in_progress[0], { kind: 'placeholder', previous: many[0] });
  assert.equal(
    manyHeld.slots.in_progress[1199]?.kind === 'item' && manyHeld.slots.in_progress[1199].item.id,
    't-1199',
  );
  assert.equal(manyHeld.counts.in_progress, 1199);

  assert.equal(
    buildWorkListModel(manyHeld, BOARD_WORK_BUCKETS, new Set()).rows[1].kind,
    'placeholder',
  );
});

test('the sidebar never folds a stopped task and moves no row under the pointer', () => {
  const ask = (id) => ({ id, bucket: 'needs_you', members: [], openChoices: [{}] });
  const stopped = (id) => ({
    id,
    bucket: 'needs_you',
    members: [{ waiting: true }],
    openChoices: [],
  });
  const run = (id) => ({ id, bucket: 'in_progress', members: [], openChoices: [] });
  const keys = (groups, open = []) =>
    buildSidebarWorkRows(groups, new Set(open)).map((row) => row.key);

  const items = [ask('a'), ask('b'), ...['s1', 's2', 's3', 's4'].map(stopped), run('r1')];
  const groups = groupSidebarWork(items);
  assert.deepEqual(keys(groups), [
    'item:needs_you:s1',
    'item:needs_you:s2',
    'item:needs_you:s3',
    'item:needs_you:s4',
    'fold:needs_you',
    'item:in_progress:r1',
  ]);
  assert.equal(buildSidebarWorkRows(groups, new Set())[4].count, 2);
  assert.deepEqual(keys(groups, ['needs_you']).slice(4, 7), [
    'fold:needs_you',
    'item:needs_you:a',
    'item:needs_you:b',
  ]);

  const later = [stopped('a'), ...items.slice(1), run('r2'), run('r3')];
  assert.deepEqual(keys(groupSidebarWork(later, groups)), keys(groups));
  const settled = groupSidebarWork(later);
  assert.equal(keys(settled)[0], 'item:needs_you:a');
  assert.deepEqual(keys(settled).slice(-2), ['fold:needs_you', 'fold:in_progress']);
  assert.deepEqual(keys(settled, ['in_progress']).slice(-4), [
    'fold:in_progress',
    'item:in_progress:r1',
    'item:in_progress:r2',
    'item:in_progress:r3',
  ]);
  const open = (id) => buildSidebarWorkRows(settled, new Set(), (item) => item.id === id);
  assert.equal(open('r2').at(-1).key, 'item:in_progress:r2');
  assert.equal(open('b').at(-2).key, 'item:needs_you:b');
});

test('sidebar section allocator shrinks short sections, preserves chats viewport, and lets tasks fill height when others collapse', () => {
  const tasksOnly = allocateSidebarSectionHeights({
    availableHeight: 600,
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 2000 },
    rooms: { visible: true, expanded: false, headerHeight: 32, contentHeight: 200 },
    chats: { visible: true, expanded: false, headerHeight: 32, contentHeight: 2000 },
  });
  assert.deepEqual(tasksOnly, { tasks: 488, rooms: 0, chats: 0 });

  const shortTasksAndRooms = allocateSidebarSectionHeights({
    availableHeight: 600,
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 96 },
    rooms: { visible: true, expanded: true, headerHeight: 32, contentHeight: 32 },
    chats: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1600 },
  });
  assert.deepEqual(shortTasksAndRooms, { tasks: 96, rooms: 32, chats: 360 });

  const competingLong = allocateSidebarSectionHeights({
    availableHeight: 600,
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
    rooms: { visible: true, expanded: true, headerHeight: 32, contentHeight: 600 },
    chats: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
  });
  assert.equal(competingLong.tasks + competingLong.rooms + competingLong.chats, 488);
  assert.ok(competingLong.chats >= 200);
  assert.ok(competingLong.tasks >= 150);
  assert.ok(competingLong.rooms >= 80);

  const shortViewport = allocateSidebarSectionHeights({
    availableHeight: 352,
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
    rooms: { visible: true, expanded: true, headerHeight: 32, contentHeight: 600 },
    chats: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
  });
  assert.equal(shortViewport.tasks + shortViewport.rooms + shortViewport.chats, 240);
  assert.ok(shortViewport.chats >= 120);

  // Compact 480pt-class window: proportional chat floor must not starve tasks or rooms.
  const compactWindow = allocateSidebarSectionHeights({
    availableHeight: 232,
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
    rooms: { visible: true, expanded: true, headerHeight: 32, contentHeight: 600 },
    chats: { visible: true, expanded: true, headerHeight: 32, contentHeight: 1500 },
  });
  assert.equal(compactWindow.tasks + compactWindow.rooms + compactWindow.chats, 120);
  assert.equal(compactWindow.chats, 60);
  assert.ok(compactWindow.tasks >= 38);
  assert.ok(compactWindow.rooms >= 20);
});

test('the host snapshot replaces previous buckets and late frames cannot cross a root switch', async () => {
  const frames = [
    { sessionId: 'root', items: [{ id: 'a', bucket: 'done' }] },
    { sessionId: 'root', items: [] },
  ];
  const output = [];
  const pending = Promise.withResolvers();
  const reading = Promise.withResolvers();
  let closed = 0;
  let i = 0;
  const stop = observeBakaStream(
    async () => ({
      async next() {
        if (i < frames.length) return frames[i++];
        reading.resolve();
        return pending.promise;
      },
      async close() {
        closed++;
      },
    }),
    (frame) => output.push(frame),
    assert.fail,
  );
  await reading.promise;
  stop();
  pending.resolve({ sessionId: 'root', items: [{ id: 'stale' }] });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(output, frames);
  assert.equal(closed, 1);
});

test('a late subscription is closed without pulling its first page', async () => {
  const ready = Promise.withResolvers();
  let closed = 0;
  const stop = observeBakaStream(() => ready.promise, assert.fail, assert.fail);
  stop();
  ready.resolve({
    next: assert.fail,
    async close() {
      closed++;
    },
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(closed, 1);
});

for (const end of ['eof', 'exception']) {
  test('work items clear stale membership and resubscribe after ' + end, async (t) => {
    t.mock.timers.enable({ apis: ['setTimeout'] });
    let opens = 0,
      closes = 0;
    const received = [],
      errors = [];
    const live = Promise.withResolvers();
    const stop = observeBakaStream(
      async () => {
        const attempt = ++opens;
        let first = true;
        return {
          async next() {
            if (first) {
              first = false;
              return { sessionId: 'baka', items: [{ id: attempt }] };
            }
            if (attempt > 1) return live.promise;
            if (end === 'exception') throw new Error('disconnected');
            return null;
          },
          async close() {
            closes++;
          },
        };
      },
      (frame) => received.push(frame?.items[0].id ?? null),
      (e) => errors.push(e.message),
    );
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(received, [1, null]);
    assert.deepEqual(errors, end === 'exception' ? ['disconnected'] : []);
    assert.equal(closes, 1);
    t.mock.timers.tick(10000);
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(received, [1, null, 2]);
    stop();
    live.resolve(null);
    await new Promise((resolve) => setImmediate(resolve));
    t.mock.timers.tick(10000);
    assert.equal(opens, 2);
    assert.equal(closes, 2);
  });
}

test('short-lived initial snapshots back off to 10 seconds and a healthy watch resets the delay', async (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: 0 });
  const stable = Promise.withResolvers();
  let opens = 0;
  const stop = observeBakaStream(
    async () => {
      const attempt = ++opens;
      let first = true;
      return {
        async next() {
          if (first) {
            first = false;
            return { sessionId: 'baka', items: [] };
          }
          if (attempt === 8) return stable.promise;
          if (attempt % 2 === 0) throw new Error('disconnected');
          return null;
        },
        async close() {},
      };
    },
    () => {},
    (error) => assert.equal(error.message, 'disconnected'),
  );
  t.after(stop);
  const settle = () => new Promise((resolve) => setImmediate(resolve));
  await settle();
  for (const delay of [250, 500, 1000, 2000, 4000, 8000, 10000]) {
    const previous = opens;
    t.mock.timers.tick(delay - 1);
    await settle();
    assert.equal(opens, previous);
    t.mock.timers.tick(1);
    await settle();
    assert.equal(opens, previous + 1);
  }
  t.mock.timers.tick(5000);
  stable.resolve(null);
  await settle();
  t.mock.timers.tick(249);
  await settle();
  assert.equal(opens, 8);
  t.mock.timers.tick(1);
  await settle();
  assert.equal(opens, 9);
});

test('an idle native child absent from root pages returns on handoff or detach, including grouped and keyboard views', () => {
  const row = (id, parentSessionId, updatedAt) => ({
    id,
    parentSessionId,
    updatedAt,
    pinned: false,
    workspace: { path: '/work' },
  });
  const worker = { ...row('child', 'baka', 3), ancestorIds: ['baka'], groupId: 'docs' };
  const ordinary = row('main', null, 1);
  const roots = [row('baka', null, 2), ordinary];
  const adopted = { rootId: 'local', sessionId: 'main', adopted: true };
  const before = indexWorkMembers({
    items: [
      {
        members: [adopted, { rootId: 'local', sessionId: 'child', adopted: false }],
      },
    ],
  });
  const direct = indexWorkMembers({
    items: [
      {
        mode: 'direct',
        members: [adopted, { rootId: 'local', sessionId: 'child', adopted: false }],
      },
    ],
  });
  const after = indexWorkMembers({ items: [{ members: [adopted] }] });
  for (const [ownership, expected] of [
    [before, ['main']],
    [direct, ['child', 'main']],
    [after, ['child', 'main']],
  ]) {
    const native = ownership.native.get('local') ?? new Set();
    const chats = mergeBakaChildren(roots, [worker], native);
    const grouped = mergeGroupedSessions(
      chats,
      workspaceSessions([worker], 'baka', 'all', true, native),
    );
    const visible = workspaceSessions(grouped, 'baka', 'all', true);
    assert.deepEqual(
      visible.map((row) => row.id),
      expected,
    );
    assert.deepEqual(
      workspaceSessions([...roots, worker], 'baka', 'all', true, native)
        .map((row) => row.id)
        .sort(),
      expected,
    );
    const groups = desktopSidebarGroups(visible, [], [], {
      mode: 'group',
      customGroups: [{ id: 'docs', name: 'Docs' }],
      withEmpty: false,
      attachBubbles: true,
    });
    assert.deepEqual(groups.flatMap((group) => group.sessions).sort(), expected);
    assert.deepEqual(browserOrder(groups, new Set(), ordinary.id), expected);
    assert.equal(ownership.managed.has(sessionKey(adopted)), true);
  }
  assert.equal(worker.parentSessionId, 'baka');
});

test('only current work buckets and Baka itself drive the tab status', () => {
  const idle = { activity: 'idle', hasActiveChildren: true, hasUnread: true };
  const adopted = (bucket) => ({ bucket, members: [{ adopted: true }] });
  assert.equal(workbenchAvatar([], idle, false), 'idle');
  assert.equal(workbenchAvatar([], idle, true), 'has-news');
  assert.equal(workbenchAvatar([], idle, false, 1), 'waiting-for-you');
  assert.equal(workbenchAvatar([], { activity: 'working' }, false), 'thinking');
  assert.equal(workbenchAvatar([adopted('in_progress')], idle, true), 'thinking');
  const waiting = workbenchAvatar([adopted('in_progress'), adopted('needs_you')], idle, false);
  assert.equal(bakaAvatarStatusKey(waiting), 'Baka · Waiting for you');
  assert.equal(workbenchAvatar([adopted('done')], idle, false), 'idle');
});

test('fleet merging respects each root watch even for matching child ids', () => {
  const child = {
    id: 'child',
    kind: 'agent',
    parentSessionId: 'baka',
    pinned: false,
    updatedAt: 2,
  };
  const ordinary = { id: 'ordinary', kind: 'agent', pinned: false, updatedAt: 1 };
  const managed = indexWorkMembers({
    items: [{ members: [{ rootId: 'local', sessionId: child.id, adopted: false }] }],
  });
  const detached = indexWorkMembers({ items: [] });
  const merged = mergeCatalogHeads(
    [
      {
        rootId: 'local',
        sessions: mergeBakaChildren([ordinary], [child], managed.native.get('local')),
        after: null,
      },
      {
        rootId: 'remote',
        sessions: mergeBakaChildren(
          [ordinary],
          [child],
          detached.native.get('remote') ?? new Set(),
        ),
        after: null,
      },
    ],
    32,
  );
  assert.deepEqual(
    merged.rows.filter((row) => row.ref.sessionId === 'child').map((row) => row.ref.rootId),
    ['remote'],
  );
  assert.equal(merged.rows.filter((row) => row.ref.sessionId === 'ordinary').length, 2);
});

test('the task board folds finished work by default and toggles each bucket on its own', () => {
  assert.deepEqual(BOARD_WORK_BUCKETS, ['needs_you', 'in_progress', 'done']);

  const boardInitial = defaultCollapsedBoardWorkBuckets();
  assert.equal(boardInitial.has('needs_you'), false);
  assert.equal(boardInitial.has('in_progress'), false);
  assert.equal(boardInitial.has('done'), true);

  const afterCollapseNeedsYou = toggleWorkBucket(boardInitial, 'needs_you');
  assert.equal(afterCollapseNeedsYou.has('needs_you'), true);
  assert.equal(afterCollapseNeedsYou.has('in_progress'), false);
  assert.equal(afterCollapseNeedsYou.has('done'), true);
  assert.equal(boardInitial.has('needs_you'), false);

  const afterExpandDone = toggleWorkBucket(afterCollapseNeedsYou, 'done');
  assert.equal(afterExpandDone.has('needs_you'), true);
  assert.equal(afterExpandDone.has('done'), false);
});

test('workItemPreview picks the highest-priority non-empty member preview and normalizes whitespace', () => {
  const item = {
    members: [
      { updatedAt: 400, preview: '   ' },
      { updatedAt: 300, working: true, preview: 'Running\n  cargo   test' },
      { updatedAt: 100, waiting: true, preview: 'Approve staging deploy?' },
      { updatedAt: 50, failed: true, preview: 'Build failed with exit 101' },
    ],
  };
  assert.equal(workItemPreview(item), 'Build failed with exit 101');
  assert.equal(workItemPreview({ members: item.members.slice(0, 3) }), 'Approve staging deploy?');
  assert.equal(workItemPreview({ members: item.members.slice(0, 2) }), 'Running cargo test');
  assert.equal(workItemPreview({ members: item.members.slice(0, 1) }), undefined);
  assert.equal(distinctWorkItemPreview('Build package', 'Build package'), undefined);
  assert.equal(distinctWorkItemPreview('Build package', '  Build package  '), undefined);
  assert.equal(
    distinctWorkItemPreview('Build package', 'Running cargo test'),
    'Running cargo test',
  );

  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: false,
      hasComputers: false,
      preview: 'Running cargo test',
    }),
    'Running cargo test',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package on Studio',
      clipped: false,
      hasComputers: true,
    }),
    undefined,
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package on Studio',
      clipped: false,
      hasComputers: true,
      preview: 'Running cargo test',
    }),
    'Build package on Studio\nRunning cargo test',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: false,
      hasComputers: false,
      preview: 'Build package',
    }),
    undefined,
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: false,
      hasComputers: false,
      mode: 'delegated',
      manualLabel: 'Manual',
    }),
    undefined,
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: false,
      hasComputers: false,
      mode: 'direct',
      manualLabel: 'Manual',
    }),
    'Manual',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: true,
      hasComputers: false,
      mode: 'direct',
      manualLabel: 'Manual',
    }),
    'Build package\nManual',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package',
      clipped: false,
      hasComputers: false,
      preview: 'Running cargo test',
      mode: 'direct',
      manualLabel: 'Manual',
    }),
    'Manual · Running cargo test',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package on Studio',
      clipped: false,
      hasComputers: true,
      preview: 'Running cargo test',
      mode: 'direct',
      manualLabel: 'Manual',
    }),
    'Build package on Studio\nManual · Running cargo test',
  );
  assert.equal(
    workItemTooltip({
      title: 'Build package',
      rowTitle: 'Build package on Studio',
      clipped: false,
      hasComputers: true,
      preview: 'Running cargo test',
      mode: 'delegated',
      manualLabel: 'Manual',
    }),
    'Build package on Studio\nRunning cargo test',
  );
});

test('switching away keeps only ready runtimes on their original live admission', () => {
  const root = { rootId: 'remote', connected: true, admission: 'first' };
  const visit = runtimeAdmission(root, true, undefined, false);
  assert.equal(visit, 'first');
  assert.equal(runtimeAdmission(root, false, undefined, false), undefined);
  assert.equal(runtimeAdmission(root, false, visit, false), undefined);
  assert.equal(runtimeAdmission(root, false, visit, true), visit);
  const offline = { ...root, connected: false, state: 'reconnecting' };
  assert.equal(runtimeAdmission(offline, true, visit, true), visit);
  assert.equal(runtimeAdmission(offline, false, visit, true), undefined);
  assert.equal(runtimeAdmission({ ...offline, state: 'offline' }, true, visit, true), undefined);
  const replaced = { ...root, admission: 'second' };
  assert.equal(runtimeAdmission(replaced, false, visit, true), undefined);
  assert.equal(runtimeAdmission(replaced, true, visit, true), 'second');
});
