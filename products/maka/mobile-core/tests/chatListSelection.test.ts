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
import { groupLogicalProjects } from '../../workbench/app/scopedRoots.ts';
import {
  adjacentChat,
  adjacentChatKey,
  beginBatch,
  bakaReadTarget,
  canMarkUnreadRows,
  unreadTargets,
  planBatch,
  reconcile,
  selectableChats,
  summarizeBatch,
  toggleAll,
  toggleChat,
  type Target,
} from '../app/screens/chats/chatListSelection.ts';

import {
  lookupInput,
  chatTabMembership,
  catalogInput,
  catalogWatchGate,
  includeRoomAgents,
  mergeUnreadRows,
  readConfirmation,
  unreadCatalogReady,
  isUnreadChat,
  roomRemovalPlan,
} from '../app/state/sessionCatalogCore.ts';

function row(rootId: string, id: string, fields: Partial<Target['session']> = {}) {
  return {
    key: rootId + '::' + id,
    rootId,
    hostName: rootId,
    session: {
      id,
      kind: 'agent',
      archived: false,
      revision: 1,
      branch: null,
      parentSessionId: null,
      activity: 'idle',
      workspace: { path: 'project' },
      ...fields,
    },
  } as const;
}

const hosts = new Map([
  ['a', 1],
  ['b', 2],
]);
const chat = row('a', 'shared');
const other = row('b', 'shared');
const room = row('a', 'room', { kind: 'room' });
const side = row('a', 'side', { branch: { side: true } });
const child = row('a', 'child', { parentSessionId: 'shared' });
const archived = row('b', 'archived', { archived: true });

test('waiting is shown on the room in All and on the dedicated member in Pending', () => {
  const member = {
    id: 'member',
    pinned: false,
    kind: 'agent',
    activity: 'waiting',
    archived: false,
    hasUnread: true,
  } as const;
  for (const homeRoom of [
    { kind: 'local', roomSessionId: 'room' },
    { kind: 'joined', membershipId: 'guest' },
  ] as const) {
    const agent = { ...member, homeRoom };
    assert.deepEqual(chatTabMembership(agent, false), {
      all: false,
      attention: true,
      unread: false,
      room: false,
    });
    assert.equal(chatTabMembership(agent, true).all, true);
  }
  assert.deepEqual(chatTabMembership({ ...member, kind: 'room', hasUnread: false }, false), {
    all: true,
    attention: false,
    unread: false,
    room: true,
  });
  assert.deepEqual(chatTabMembership(member, false), {
    all: true,
    attention: true,
    unread: true,
    room: false,
  });
});

test('only visible chats contribute to the unread tab and project dot', () => {
  const chat = {
    kind: 'agent',
    pinned: false,
    activity: 'idle',
    archived: false,
    hasUnread: true,
  } as const;
  const member = { ...chat, homeRoom: { kind: 'local', roomSessionId: 'room' } } as const;
  const rows = [
    { ...member, id: 'member' },
    { ...chat, id: 'chat' },
    { ...chat, id: 'room', kind: 'room', unreadCount: 2 },
    { ...chat, id: 'archived', archived: true },
    { ...chat, id: 'historical', bakaChat: false },
  ] as const;
  const unread = rows.filter((row) => chatTabMembership(row, true).unread);
  assert.deepEqual(
    unread.map((row) => row.id),
    ['chat', 'room'],
  );
  assert.deepEqual(
    rows.filter((row) => row.kind === 'agent' && isUnreadChat(row)).map((row) => row.id),
    ['chat'],
  );
});

test('Chats and search keep Baka work out until the host gives the user the conversation', () => {
  const child = { ...row('a', 'worker').session, parentSessionId: 'baka', hasUnread: true };
  for (const searching of [false, true]) {
    for (const activity of ['working', 'idle'] as const) {
      const worker = { ...child, activity };
      assert.equal(chatTabMembership(worker, searching, 'baka').all, false);
      assert.equal(
        chatTabMembership({ ...worker, bakaChat: false }, searching, 'replacement').unread,
        false,
      );
      assert.equal(chatTabMembership({ ...worker, bakaChat: true }, searching, 'baka').all, true);
    }
  }
  assert.equal(chatTabMembership({ ...child, archived: true }, false, 'baka').all, true);
});

test('an individually archived room agent remains visible for restore without a search', () => {
  const member = {
    id: 'member',
    pinned: false,
    kind: 'agent',
    activity: 'idle',
    homeRoom: { kind: 'local', roomSessionId: 'room' },
    archived: true,
    hasUnread: false,
  } as const;
  assert.equal(chatTabMembership(member, false).all, true);
  assert.equal(chatTabMembership({ ...member, archived: false }, false).all, false);
});

test('search and Pending can surface a room agent without duplicating an already promoted chat', () => {
  const promoted = row('a', 'agent');
  const waiting = row('b', 'agent', { activity: 'waiting' });
  const roots = [room, promoted];
  assert.equal(catalogInput('all').rootsOnly, true);
  assert.equal(catalogInput('active_or_unread').rootsOnly, true);
  assert.equal(catalogInput('needs_you').rootsOnly, false);
  assert.equal(lookupInput('agent', 'Agent').rootsOnly, false);
  assert.equal(lookupInput('agent', 'Agent').titleQuery, 'Agent');
  const matches = includeRoomAgents(roots, [row('a', 'agent', { activity: 'waiting' }), waiting]);
  assert.deepEqual(matches, [room, promoted, waiting]);
  assert.deepEqual(roots, [room, promoted]);
});

test('a delete confirmation only authorizes the previewed agents of each room on each computer', () => {
  const second = row('b', 'room', { kind: 'room' });
  const plan = roomRemovalPlan([
    { key: room.key, exclusiveSessionIds: ['first'], externalHumanCount: 2 },
    { key: second.key, exclusiveSessionIds: ['second', 'third'], externalHumanCount: 1 },
  ]);
  assert.equal(plan.count, 3);
  assert.equal(plan.people, 3);
  const remove = plan.confirm(false);
  assert.deepEqual(remove(room.key), { action: 'remove', confirmedMemberIds: ['first'] });
  assert.deepEqual(remove(second.key), {
    action: 'remove',
    confirmedMemberIds: ['second', 'third'],
  });
  assert.deepEqual(remove(chat.key), { action: 'remove' });
  const keep = plan.confirm(true);
  assert.deepEqual(keep(room.key), { action: 'remove_keep_members' });
  assert.deepEqual(keep(chat.key), { action: 'remove' });
});

test('an idle parent becomes ineligible while a child is active', () => {
  const selected = selectableChats([chat], hosts, false);
  const busy = row('a', 'shared', { hasActiveChildren: true });
  const available = selectableChats([busy, other], hosts, false);
  assert.deepEqual([...available.keys()], [other.key]);
  assert.equal(reconcile(selected, available).size, 0);
  assert.deepEqual(planBatch(selected, available, 'delete').unavailable, [...selected.values()]);
});

test('Select All includes only online idle rows in the current view; toggling preserves host identity', () => {
  const choices = selectableChats(
    [
      chat,
      other,
      room,
      archived,
      row('offline', 'copy'),
      row('b', 'running', { activity: 'working' }),
      row('a', 'pending', { activity: 'waiting' }),
    ],
    hosts,
    false,
  );
  const one = toggleChat(new Map(), choices, chat.key);
  const all = toggleAll(one, choices);
  assert.deepEqual([...all.keys()], [chat.key, other.key, room.key]);
  assert.deepEqual([...toggleChat(all, choices, other.key).keys()], [chat.key, room.key]);
  assert.deepEqual([...toggleChat(one, choices, 'offline::copy').keys()], [chat.key]);
  assert.equal(toggleAll(all, choices).size, 0);
  const replacement = selectableChats([other], hosts, false);
  assert.deepEqual([...toggleAll(one, replacement).keys()], [other.key]);
  assert.equal(one.size, 1);
});

test('reconciliation preserves reorder but never resurrects a lost, changed or reconnected selection', () => {
  const initial = selectableChats([chat, room, other, side], hosts, false);
  const changed = row('a', 'side', { revision: 2 });
  const refreshed = selectableChats([other, changed, chat], hosts, false);
  const kept = reconcile(initial, refreshed);
  assert.deepEqual([...kept.keys()], [chat.key, other.key]);
  for (const generations of [
    new Map([['a', 1]]),
    new Map([
      ['a', 1],
      ['b', 3],
    ]),
  ]) {
    const next = reconcile(kept, selectableChats([chat, other], generations, false));
    assert.deepEqual([...reconcile(next, initial).keys()], [chat.key]);
  }
  const deletion = planBatch(initial, refreshed, 'delete');
  assert.deepEqual(
    deletion.unavailable.map((t) => t.key),
    [room.key, side.key],
  );
});

test('Rooms support lifecycle edits; workspace moves reject mixed hosts, Rooms, side branches and children', () => {
  const choices = selectableChats([chat, room, other, side, child], hosts, false);
  for (const action of ['archive', 'delete'] as const) {
    const plan = planBatch(choices, choices, action);
    assert.deepEqual(plan.unavailable, []);
    assert.deepEqual(
      plan.byHost.get('a')?.map((t) => t.key),
      [chat.key, room.key, side.key, child.key],
    );
    assert.deepEqual(
      plan.byHost.get('b')?.map((t) => t.key),
      [other.key],
    );
  }
  const move = planBatch(choices, choices, 'move');
  assert.equal(move.mixedMove, true);
  assert.deepEqual(
    move.unavailable.map((t) => t.key),
    [room.key, side.key, child.key],
  );
  assert.equal(planBatch(choices, choices, 'restore').unavailable.length, choices.size);
  const compatible = selectableChats([chat, row('a', 'second')], hosts, false);
  const same = planBatch(compatible, compatible, 'move');
  assert.equal(same.mixedMove, false);
  assert.equal(same.byHost.get('a')?.length, 2);
  assert.equal(same.unavailable.length, 0);
});

test('archived chats and Rooms can only be restored or deleted', () => {
  const choices = selectableChats(
    [chat, archived, row('a', 'room', { kind: 'room', archived: true })],
    hosts,
    true,
  );
  assert.equal(choices.size, 2);
  for (const action of ['restore', 'delete'] as const)
    assert.equal(planBatch(choices, choices, action).unavailable.length, 0);
  for (const action of ['archive', 'move'] as const)
    assert.equal(planBatch(choices, choices, action).unavailable.length, 2);
});

test('partial success retains only failed identities and aggregates repeated errors per host', () => {
  const [first, second, third, fourth] = selectableChats(
    [chat, room, other, child],
    hosts,
    false,
  ).values();
  const result = summarizeBatch([
    { target: first, kind: 'failed', error: 'offline' },
    { target: second, kind: 'failed', error: 'offline' },
    { target: third, kind: 'failed', error: 'offline' },
    { target: fourth, kind: 'changed' },
  ]);
  assert.equal(result.succeeded, 1);
  assert.deepEqual([...result.failed.keys()], [chat.key, room.key, other.key]);
  assert.deepEqual(
    [...result.errors],
    [
      ['a: offline', 2],
      ['b: offline', 1],
    ],
  );
});

test('a chat already in the destination is not reported as a successful write', () => {
  const [first, second] = selectableChats([chat, row('a', 'second')], hosts, false).values();
  const result = summarizeBatch([
    { target: first, kind: 'unchanged' },
    { target: second, kind: 'changed' },
  ]);
  assert.equal(result.succeeded, 1);
  assert.equal(result.unchanged, 1);
  assert.equal(result.failed.size, 0);
});

test('leaving Chats suppresses both success and failure feedback even before selection resets', () => {
  const selection = selectableChats([chat], hosts, false);
  const [target] = selection.values();
  let active = true;
  const batch = beginBatch(
    () => active,
    () => 1,
    () => selection,
  );
  active = false;
  assert.equal(batch.current(), false);
  assert.equal(batch.settle([{ target, kind: 'changed' }]), undefined);
  assert.equal(batch.settle([{ target, kind: 'failed', error: 'offline' }]), undefined);
});

test('returning to Chats cannot apply an earlier batch to a new selection of the same chats', () => {
  const selection = selectableChats([chat, other], hosts, false);
  const [first, second] = selection.values();
  let epoch = 1;
  const batch = beginBatch(
    () => true,
    () => epoch,
    () => selection,
  );
  epoch++;
  assert.equal(batch.current(), false);
  assert.equal(
    batch.settle([
      { target: first, kind: 'changed' },
      { target: second, kind: 'failed', error: 'busy' },
    ]),
    undefined,
  );
});

test('an active batch reports every failure but reselects only still-eligible failures', () => {
  let selection = selectableChats([chat, room, other], hosts, false);
  const [first, second, third] = selection.values();
  const batch = beginBatch(
    () => true,
    () => 1,
    () => selection,
  );
  selection = reconcile(selection, selectableChats([chat, room], hosts, false));
  const result = batch.settle([
    { target: first, kind: 'changed' },
    { target: second, kind: 'failed', error: 'busy' },
    { target: third, kind: 'failed', error: 'offline' },
  ]);
  assert.ok(result);
  assert.equal(result.succeeded, 1);
  assert.deepEqual([...result.errors.keys()], ['a: busy', 'b: offline']);
  assert.ok(result.remaining);
  assert.deepEqual([...result.remaining.keys()], [room.key]);
});

test('refresh removing the last selected row still allows an active success summary', () => {
  let selection = selectableChats([chat], hosts, false);
  const [target] = selection.values();
  const batch = beginBatch(
    () => true,
    () => 1,
    () => selection,
  );
  selection = new Map();
  const result = batch.settle([{ target, kind: 'changed' }]);
  assert.equal(result?.succeeded, 1);
  assert.equal(result?.remaining, null);
});

test('a delete confirmation binds the exact selection, revision and connection, not just the count', () => {
  let selection = selectableChats([chat], hosts, false);
  let epoch = 1;
  const batch = beginBatch(
    () => true,
    () => epoch,
    () => selection,
  );
  assert.ok(batch.canConfirm(selection));
  assert.equal(
    batch.canConfirm(selectableChats([row('a', 'shared', { revision: 2 })], hosts, false)),
    false,
  );
  assert.equal(batch.canConfirm(selectableChats([chat], new Map([['a', 2]]), false)), false);
  selection = selectableChats([room], hosts, false);
  assert.equal(batch.canConfirm(selection), false);
  const next = beginBatch(
    () => true,
    () => epoch,
    () => selection,
  );
  epoch++;
  assert.equal(next.canConfirm(selection), false);
});

test('keyboard switching follows displayed order across hosts and wraps only within the list', () => {
  const a = row('home', '1');
  const b = row('work', '1');
  const c = row('work', '2');
  const rows = [b, c, a];
  assert.equal(adjacentChat(rows.values(), b.key, 1), c);
  assert.equal(adjacentChat(rows.values(), a.key, -1), c);
  assert.equal(adjacentChat(rows, b.key, -1), a);
  assert.equal(adjacentChat(rows, a.key, 1), b);
  assert.equal(adjacentChat([a], a.key, 1), undefined);
  assert.equal(adjacentChat([b, c], a.key, -1), undefined);
});

test('keyboard navigation follows visible chat identities and stops at either edge', () => {
  const rows = [{ key: 'b' }, { key: 'a' }, { key: 'c' }];
  assert.equal(adjacentChatKey([], undefined, 1), undefined);
  assert.equal(adjacentChatKey(rows, undefined, 1), 'b');
  assert.equal(adjacentChatKey(rows, undefined, -1), 'c');
  assert.equal(adjacentChatKey(rows, 'b', -1), 'b');
  assert.equal(adjacentChatKey(rows, 'c', 1), 'c');
  assert.equal(adjacentChatKey(rows, 'a', -1), 'b');
  assert.equal(adjacentChatKey(rows, 'a', 1), 'c');
  assert.equal(adjacentChatKey(rows, 'removed', 1), undefined);
});

test('Baka marks only unread cursors, including an outbox outside the loaded catalog', () => {
  const host = { rootId: 'mac' };
  const outbox = { sessionId: 'baka', through: 7, readThrough: 5 };
  const baka = { host, generation: 2, outbox };
  const session = { session: { hasUnread: true, tailMessageId: 'tail' } };
  const caughtUp = { ...baka, outbox: { ...outbox, readThrough: 7 } };
  assert.equal(bakaReadTarget(caughtUp), undefined);
  assert.deepEqual(bakaReadTarget(baka), {
    rootId: 'mac',
    generation: 2,
    sessionId: 'baka',
    through: 7,
    messageId: undefined,
  });
  assert.deepEqual(bakaReadTarget({ ...caughtUp, session }), {
    rootId: 'mac',
    generation: 2,
    sessionId: 'baka',
    through: undefined,
    messageId: 'tail',
  });
  assert.deepEqual(bakaReadTarget({ ...baka, session }), {
    rootId: 'mac',
    generation: 2,
    sessionId: 'baka',
    through: 7,
    messageId: 'tail',
  });
});

test('unread windows replace stale tails and include off-page chats without losing offline rows', () => {
  const item = (rootId: string, id: string, tail: string, hasUnread = true) => ({
    key: rootId + '::' + id,
    rootId,
    session: { id, tailMessageId: tail, hasUnread, archived: false },
  });
  const old = item('a', 'old', '1');
  const offline = item('b', 'shared', '2');
  const prior = item('a', 'shared', '3', false);
  const current = item('a', 'shared', '4');
  const older = item('a', 'older', '5');
  const rows = mergeUnreadRows([old, offline, prior], new Map([['a', [current, older]]]));
  assert.deepEqual(rows, [offline, current, older]);
  assert.deepEqual(mergeUnreadRows(rows, new Map([['a', []]])), [offline]);
  const targets = unreadTargets(rows, new Map([['a', 7]]));
  current.session.tailMessageId = 'new arrival';
  assert.deepEqual(
    [...targets],
    [
      [
        'a',
        {
          generation: 7,
          messages: [
            { sessionId: 'shared', messageId: '4' },
            { sessionId: 'older', messageId: '5' },
          ],
        },
      ],
    ],
  );
});

test('unread project groups exclude read sessions without losing the Pending count', () => {
  const item = (id: string, path: string, hasUnread: boolean, activity: 'waiting' | 'idle') => ({
    rootId: 'a',
    key: 'a::' + id,
    session: {
      id,
      title: id,
      kind: 'agent' as const,
      workspace: { path },
      hasUnread,
      activity,
      archived: false,
      pinned: false,
      updatedAt: 1,
    },
  });
  const pending = item('pending', '/pending', false, 'waiting');
  const readInProject = item('read', '/unread', false, 'idle');
  const unread = item('unread', '/unread', true, 'idle');
  const rows = mergeUnreadRows([pending, readInProject], new Map([['a', [unread]]]));
  const projectRows = rows
    .filter(({ session }) => isUnreadChat(session))
    .map(({ rootId, session }) => ({
      ref: { rootId, sessionId: session.id, kind: session.kind },
      session,
    }));
  const projects = groupLogicalProjects(projectRows, new Map(), new Map()).filter(
    (group) => group.sessions.length,
  );
  assert.deepEqual(
    projects.map((group) => [group.name, group.sessions.map(({ session }) => session.id)]),
    [['/unread', ['unread']]],
  );
  assert.equal(rows.filter(({ session }) => chatTabMembership(session, false).attention).length, 1);
  assert.equal(isUnreadChat({ ...unread.session, archived: true }), false);
  assert.equal(
    isUnreadChat({ ...unread.session, homeRoom: { kind: 'local', roomSessionId: 'room' } }),
    false,
  );
});

test('agentless cached unread rows are not submitted while online agents remain writable', () => {
  const item = (rootId: string, id: string, hasUnread: boolean) => ({
    rootId,
    key: rootId + '::' + id,
    session: { id, hasUnread, archived: false, tailMessageId: 'tail' },
  });
  const old = item('disabled', 'old', true);
  const pending = item('disabled', 'pending', false);
  const current = item('a', 'current', true);
  const rows = mergeUnreadRows(
    [old, pending],
    new Map([
      ['disabled', []],
      ['a', [current]],
    ]),
  );
  assert.deepEqual(rows, [pending, current]);
  assert.equal(canMarkUnreadRows(rows, hosts), true);
  assert.deepEqual(
    [...unreadTargets(rows, hosts)],
    [['a', { generation: 1, messages: [{ sessionId: 'current', messageId: 'tail' }] }]],
  );
});

test('unread readiness skips agentless hosts but never offline or stale agent pages', () => {
  const agentless = {
    generation: 4,
    hasAgent: false,
    page: { generation: 3, kind: 'failed' as const },
  };
  const ready = { generation: 8, hasAgent: true, page: { generation: 8, kind: 'idle' as const } };
  assert.equal(unreadCatalogReady([]), false);
  assert.equal(unreadCatalogReady([agentless, ready]), true);
  assert.equal(unreadCatalogReady([agentless, null]), false);
  assert.equal(
    unreadCatalogReady([agentless, { ...ready, page: { generation: 7, kind: 'idle' } }]),
    false,
  );
  assert.equal(
    unreadCatalogReady([agentless, { ...ready, page: { generation: 8, kind: 'syncing' } }]),
    false,
  );
});

test('observed advanced tails remain unread without turning successful RPCs into rejections', () => {
  const observed = {
    kind: 'observed' as const,
    session: {
      id: 'chat',
      hasUnread: false,
      lastReadMessageId: 'old',
    } as import('../app/bridge.ts').AgentSession,
  };
  assert.equal(readConfirmation(observed, 'chat', 'old'), true);
  assert.equal(
    readConfirmation(
      { ...observed, session: { ...observed.session, hasUnread: true } },
      'chat',
      'old',
    ),
    false,
  );
  assert.equal(
    readConfirmation(
      { ...observed, session: { ...observed.session, lastReadMessageId: 'new' } },
      'chat',
      'old',
    ),
    false,
  );
  const reason = 'session_unavailable' as const;
  assert.throws(
    () => readConfirmation({ kind: 'rejected', reason }, 'chat', 'old'),
    (error) => error instanceof Error && error.cause === reason,
  );
});

test('mark all keeps same-named chats separate across computers and skips missing tails', () => {
  const item = (rootId: string, tailMessageId: string | null) => ({
    rootId,
    session: { id: 'same', tailMessageId, hasUnread: true, archived: false },
  });
  const targets = unreadTargets([item('a', 'first'), item('b', 'second'), item('a', null)], hosts);
  assert.deepEqual(
    [...targets],
    [
      ['a', { generation: 1, messages: [{ sessionId: 'same', messageId: 'first' }] }],
      ['b', { generation: 2, messages: [{ sessionId: 'same', messageId: 'second' }] }],
    ],
  );
});

test('unread watch coalesces a batch and deduplicates each revision', () => {
  const reads: string[] = [];
  const gate = catalogWatchGate((page: { revision: string }) => reads.push(page.revision));
  gate.receive({ revision: 'one' });
  gate.receive({ revision: 'one' });
  gate.pause();
  gate.receive({ revision: 'two' });
  gate.receive({ revision: 'two' });
  gate.receive({ revision: 'three' });
  assert.deepEqual(reads, ['one']);
  gate.resume();
  gate.receive({ revision: 'three' });
  assert.deepEqual(reads, ['one', 'three']);
  gate.reset();
  gate.receive({ revision: 'three' });
  assert.deepEqual(reads, ['one', 'three', 'three']);
});

test('visible offline or cursorless unread rows disable the whole batch', () => {
  const row = (rootId: string, tailMessageId: string | null, hasUnread = true) => ({
    rootId,
    session: { tailMessageId, hasUnread },
  });
  const online = row('a', 'tail');
  assert.equal(canMarkUnreadRows([online, row('offline', 'tail')], hosts), false);
  assert.equal(canMarkUnreadRows([online, row('a', null)], hosts), false);
  assert.equal(canMarkUnreadRows([online, row('offline', null, false)], hosts), true);
});
