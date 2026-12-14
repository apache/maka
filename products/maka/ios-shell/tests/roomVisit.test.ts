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
import { locateRoomVisit, roomPlacement, roomVisitPlan } from '../app/state/roomVisit.ts';

const rows = [
  { id: 'read', sequence: 3, author: { kind: 'session' } },
  { id: 'mine', sequence: 8, author: { kind: 'human' } },
  { id: 'first', sequence: 13, author: { kind: 'remote' } },
  { id: 'tail', sequence: 18, author: { kind: 'session' } },
] as const;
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
  const page = { items: rows.slice(1, 3), before: null, after: 'first' };
  const reads: unknown[] = [];
  const opening = locateRoomVisit(observed, rows.slice(3), false, true, async (position) => {
    reads.push(position);
    return page;
  });
  observed.hasUnread = false;
  observed.lastReadMessageId = 'tail';
  const plan = await opening;
  assert.deepEqual(reads, [{ kind: 'start' }]);
  assert.equal(plan.kind, 'place');
  assert.equal(plan.target, 'first');
  assert.deepEqual(plan.window, { anchor: 'first', page });
});

test('neither boundary lookup scans beyond an own-only prefix or borrows the incoming tail', async () => {
  for (const cursor of [null, 'read']) {
    const reads: unknown[] = [];
    const plan = await locateRoomVisit(
      { hasUnread: true, lastReadMessageId: cursor },
      rows.slice(3),
      false,
      true,
      async (position) => {
        reads.push(position);
        return { items: rows.slice(cursor ? 0 : 1, 2), after: 'mine' };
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
    true,
    async () => ({ items: rows.slice(1, 3) }),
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
