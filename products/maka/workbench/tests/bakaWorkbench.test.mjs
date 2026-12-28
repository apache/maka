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
import { workbenchAvatar, bakaAvatarStatusKey } from '../app/bakaAvatarState.ts';
import {
  browserOrder,
  mergeBakaChildren,
  mergeGroupedSessions,
  desktopSidebarGroups,
} from '../app/conversationGroups.ts';
import { mergeCatalogHeads, sessionKey } from '../app/scopedRoots.ts';
import { workspaceSessions } from '../app/sessionNesting.ts';
import assert from 'node:assert/strict';
import {
  attentionItems,
  canHandOff,
  shouldOpenBaka,
  workMember,
  workItemsOn,
  sameSession,
  observeBakaStream,
  indexWorkMembers,
} from '../app/bakaWorkbenchCore.ts';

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
});

test('sidebar hover keeps missing and moved tasks blank until the pointer leaves', () => {
  const first = { id: 'a', bucket: 'needs_you' };
  const middle = { id: 'b', bucket: 'needs_you' };
  const last = { id: 'c', bucket: 'to_review' };
  const initial = attentionItems([first, middle, last]);
  const incoming = { id: 'd', bucket: 'needs_you' };
  const updated = { ...last, title: 'Ready' };
  const running = { ...first, bucket: 'in_progress' };
  const held = attentionItems([updated, running, incoming], initial);
  assert.deepEqual(held, { items: [null, null, updated], links: [], count: 2 });

  const latest = [updated, middle, running, incoming];
  assert.deepEqual(attentionItems(latest, held), {
    items: [null, null, updated],
    links: [],
    count: 3,
  });
  assert.deepEqual(attentionItems(latest), {
    items: [middle, incoming, updated],
    links: [{ kind: 'running', count: 1 }],
    count: 3,
  });
});

test('hover keeps the last task and board links in place even when the group empties', () => {
  const tasks = ['a', 'b', 'c', 'd', 'e', 'f'].map((id) => ({ id, bucket: 'to_review' }));
  const running = { id: 'g', bucket: 'in_progress' };
  const initial = attentionItems([...tasks, running]);
  const remaining = tasks.slice(1);
  const held = attentionItems([...remaining, running], initial);
  assert.deepEqual(held, {
    items: [null, ...tasks.slice(1, 5)],
    links: [
      { kind: 'more', count: 1 },
      { kind: 'running', count: 1 },
    ],
    count: 5,
  });
  const done = [{ ...tasks[4], bucket: 'accepted' }];
  assert.deepEqual(attentionItems(done, held), {
    items: [null, null, null, null, null],
    links: [null, null],
    count: 0,
  });
  assert.deepEqual(attentionItems(done), { items: [], links: [], count: 0 });
});

test('the host snapshot replaces previous buckets and late frames cannot cross a root switch', async () => {
  const frames = [
    { sessionId: 'root', items: [{ id: 'a', bucket: 'accepted' }] },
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

test('an idle native child absent from root pages returns after detach, including grouped and keyboard views', () => {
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
  const after = indexWorkMembers({ items: [{ members: [adopted] }] });
  for (const [ownership, expected] of [
    [before, ['main']],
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
  assert.equal(workbenchAvatar([adopted('accepted'), adopted('to_review')], idle, false), 'idle');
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
