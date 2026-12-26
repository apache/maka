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
  locateRoomVisit,
  roomPlacement,
  roomVisitDestination,
  roomVisitPlan,
} from '../app/state/roomVisit.ts';

const rows = [
  { id: 'read', sequence: 3, author: { kind: 'session' } },
  { id: 'mine', sequence: 8, author: { kind: 'human' } },
  { id: 'first', sequence: 13, author: { kind: 'remote' } },
  { id: 'tail', sequence: 18, author: { kind: 'session' } },
] as const;
const visible = () =>
  roomPlacement(
    () => true,
    () => true,
  );
const session = { hasUnread: true, lastReadMessageId: 'read' };

test('the visit keeps the first incoming message across a read acknowledgement', () => {
  const observed = { ...session };
  const opening = roomVisitPlan(observed, rows, false, true);
  observed.hasUnread = false;
  observed.lastReadMessageId = 'tail';
  assert.equal(opening.kind, 'place');
  assert.equal(opening.target, 'first');
  assert.equal(roomVisitPlan(observed, rows, false, true).kind, 'none');
});

test('a drag keeps a loaded divider without navigating or requesting an older boundary', () => {
  const reading = roomVisitPlan(session, rows, false, false);
  assert.equal(reading.kind, 'line');
  assert.equal(reading.target, 'first');
  const tail = rows.slice(2);
  assert.equal(roomVisitPlan(session, tail, false, false).kind, 'none');
  assert.equal(roomVisitPlan(session, tail, false, true).kind, 'fetch');
});

test('an unread Room without a cursor needs the true beginning, not the first row of a truncated tail', () => {
  const start = { hasUnread: true, lastReadMessageId: null };
  const page = rows.slice(1);
  assert.equal(roomVisitPlan(start, page, false, true).kind, 'none');
  const opening = roomVisitPlan(start, page, true, true);
  assert.equal(opening.kind, 'place');
  assert.equal(opening.target, 'first');
});

test('an older anchor page cannot invent an incoming row across a gap in history', () => {
  const around = rows.slice(0, 2);
  assert.equal(roomVisitPlan(session, around, false, true).kind, 'none');
  const found = roomVisitPlan(session, rows.slice(0, 3), false, true);
  assert.equal(found.kind, 'place');
  assert.equal(found.target, 'first');
});

test('a truncated unread Room opens one start page and keeps its continuation and frozen target', async () => {
  const observed = { hasUnread: true, lastReadMessageId: null as string | null };
  const page = { items: rows.slice(1, 3), before: null, after: 'first', through: 18 };
  const reads: unknown[] = [];
  const opening = locateRoomVisit(
    observed,
    rows.slice(3),
    false,
    18,
    visible(),
    async (position) => {
      reads.push(position);
      return page;
    },
  );
  observed.hasUnread = false;
  observed.lastReadMessageId = 'tail';
  const plan = await opening;
  assert.deepEqual(reads, [{ kind: 'start' }]);
  assert.equal(plan.kind, 'place');
  assert.equal(plan.target, 'first');
  assert.deepEqual(plan.window, { anchor: 'first', page, position: { kind: 'start' } });
});

test('neither boundary lookup crosses the frozen end or borrows a newer incoming tail', async () => {
  for (const cursor of [null, 'read']) {
    const reads: unknown[] = [];
    const plan = await locateRoomVisit(
      { hasUnread: true, lastReadMessageId: cursor },
      rows.slice(3),
      false,
      8,
      visible(),
      async (position) => {
        reads.push(position);
        return { items: rows.slice(cursor ? 0 : 1, 2), after: null, through: 8 };
      },
    );
    assert.equal(plan.kind, 'none');
    assert.deepEqual(reads, [
      cursor ? { kind: 'around_message', messageId: cursor } : { kind: 'start' },
    ]);
  }
});

test('a covered opening resumes once after both background and pairing clear', async () => {
  let active = true;
  let pairing = false;
  const placement = roomPlacement(
    () => true,
    () => active && !pairing,
  );
  const targets: string[] = [];
  const opening = locateRoomVisit(
    { hasUnread: true, lastReadMessageId: null },
    rows.slice(3),
    false,
    18,
    placement,
    async () => ({ items: rows.slice(1, 3), through: 18, after: 'first' }),
  );
  active = false;
  const plan = await opening;
  assert.equal(plan.kind, 'place');
  placement.schedule(() => targets.push(plan.target));
  pairing = true;
  active = true;
  placement.resume();
  assert.deepEqual(targets, []);
  pairing = false;
  placement.resume();
  active = false;
  placement.resume();
  active = true;
  placement.resume();
  assert.deepEqual(targets, ['first']);
});

test('a stale response and a drag or jump before resume cannot take the list back', () => {
  let generation = 1;
  let opened = false;
  let foreground = false;
  const visit = (id: number) =>
    roomPlacement(
      () => generation === id && !opened,
      () => foreground,
    );
  const old = visit(1);
  const current = visit(++generation);
  const moves: string[] = [];
  current.schedule(() => moves.push('current'));
  opened = true;
  foreground = true;
  current.resume();
  opened = false;
  old.schedule(() => moves.push('old'));
  current.resume();
  assert.deepEqual(moves, []);
});

test('start and around follow consecutive 48-row pages at one cut and anchor the target page', async () => {
  const history = Array.from({ length: 160 }, (_, index) => ({
    ...(index === 97 ? rows[2] : index === 159 ? rows[3] : rows[1]),
    id: String(index + 1),
    sequence: index + 1,
  }));
  for (const cursor of [null, '25']) {
    const observed = { hasUnread: true, lastReadMessageId: cursor };
    const reads: unknown[] = [];
    const opening = locateRoomVisit(
      observed,
      history.slice(-48),
      false,
      160,
      visible(),
      async (position, through) => {
        reads.push([position, through]);
        const offset = position.kind === 'after_message' ? Number(position.messageId) : 0;
        const items = history.slice(offset, offset + 48);
        return { items, through, before: offset ? items[0].id : null, after: items.at(-1)!.id };
      },
    );
    observed.hasUnread = false;
    observed.lastReadMessageId = '160';
    const plan = await opening;
    assert.deepEqual(reads, [
      [cursor ? { kind: 'around_message', messageId: cursor } : { kind: 'start' }, 160],
      [{ kind: 'after_message', messageId: '48' }, 160],
      [{ kind: 'after_message', messageId: '96' }, 160],
    ]);
    assert.equal(plan.kind, 'place');
    assert.equal(plan.target, '98');
    assert.deepEqual(plan.window, {
      anchor: '98',
      position: { kind: 'after_message', messageId: '96' },
      page: { items: history.slice(96, 144), through: 160, before: '97', after: '144' },
    });
  }
});

test('a changed cut, repeated page or invalid continuation cannot establish a divider', async () => {
  for (const page of [
    { through: 19, items: rows.slice(2) },
    { through: 18, items: rows.slice(1) },
    { through: 18, items: [rows[2], { ...rows[1], sequence: 15 }], after: 'mine' },
    { through: 18, items: rows.slice(2, 3), after: 'mine' },
  ]) {
    await assert.rejects(
      locateRoomVisit(session, rows.slice(3), false, 18, visible(), async (position) =>
        position.kind === 'after_message'
          ? page
          : { through: 18, items: rows.slice(0, 2), after: 'mine' },
      ),
      /did not advance/,
    );
  }
});

test('a long own-only history stops at four reads without guessing from the tail', async () => {
  let reads = 0;
  const plan = await locateRoomVisit(
    { hasUnread: true },
    rows.slice(3),
    false,
    18,
    visible(),
    async () => {
      const sequence = ++reads;
      const id = String(sequence);
      return { through: 18, items: [{ ...rows[1], sequence, id }], after: id };
    },
  );
  assert.equal(reads, 4);
  assert.equal(plan.kind, 'none');
});

test('takeover or a stale visit during the lookup stops further reads and discards the pending page', async () => {
  for (const stopAt of [1, 2]) {
    let live = true;
    let reads = 0;
    const placement = roomPlacement(
      () => live,
      () => true,
    );
    const plan = await locateRoomVisit(session, rows.slice(3), false, 18, placement, async () => {
      if (++reads === stopAt) live = false;
      return reads === 1
        ? { through: 18, items: rows.slice(0, 2), after: 'mine' }
        : { through: 18, items: rows.slice(2) };
    });
    assert.equal(plan.kind, 'none');
    assert.equal(reads, stopAt);
  }
});

test('a covered continuation waits for foreground and is dropped if the visit exits first', async () => {
  for (const exit of [false, true]) {
    let live = true;
    let foreground = true;
    let reads = 0;
    const placement = roomPlacement(
      () => live,
      () => foreground,
    );
    const opening = locateRoomVisit(
      session,
      rows.slice(3),
      false,
      18,
      placement,
      async (position) => {
        reads++;
        if (position.kind === 'after_message') return { through: 18, items: rows.slice(2) };
        foreground = false;
        return { through: 18, items: rows.slice(0, 2), after: 'mine' };
      },
    );
    await new Promise<void>((done) => setImmediate(done));
    assert.equal(reads, 1);
    if (exit) live = false;
    else foreground = true;
    placement.resume();
    const plan = await opening;
    assert.equal(plan.kind, exit ? 'none' : 'place');
    assert.equal(reads, exit ? 1 : 2);
  }
});

test('only a shared message bridges the fourth page to the captured tail', async () => {
  for (const through of [220, 240, 250]) {
    const history = Array.from({ length: through }, (_, index) => ({
      ...(index === 206 ? rows[2] : rows[1]),
      id: String(index + 1),
      sequence: index + 1,
    }));
    let reads = 0;
    const plan = await locateRoomVisit(
      { hasUnread: true },
      history.slice(-48),
      false,
      through,
      visible(),
      async (position, cut) => {
        reads++;
        const offset = position.kind === 'after_message' ? Number(position.messageId) : 0;
        const items = history.slice(offset, offset + 48);
        return { items, through: cut, after: items.at(-1)!.id };
      },
    );
    assert.equal(reads, 4);
    // The fourth page ends at 192. A tail starting at 193 is not proof of overlap.
    if (through === 220) assert.deepEqual(plan, { kind: 'place', target: '207', window: null });
    else assert.equal(plan.kind, 'none');
  }
});

test('an early overlap stops the scan and resolves the target against the live list on resume', async () => {
  for (const live of [rows.slice(2), rows.slice(3)]) {
    let foreground = true;
    const placement = roomPlacement(
      () => true,
      () => foreground,
    );
    let reads = 0;
    const plan = await locateRoomVisit(session, rows.slice(1), false, 18, placement, async () => {
      reads++;
      return { items: rows.slice(0, 2), through: 18, after: 'mine' };
    });
    assert.equal(reads, 1);
    assert.equal(plan.kind, 'place');
    assert.equal(plan.window, null);
    foreground = false;
    let transcript = rows.slice(1).map(({ id }) => ({ key: id }));
    const destinations: ReturnType<typeof roomVisitDestination>[] = [];
    placement.schedule(() => destinations.push(roomVisitDestination(transcript, plan.target)));
    transcript = live.map(({ id }) => ({ key: id }));
    foreground = true;
    placement.resume();
    assert.deepEqual(destinations, [
      live.length === 2 ? { kind: 'message', index: 0 } : { kind: 'latest' },
    ]);
  }
});
