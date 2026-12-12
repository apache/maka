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
import { roomTailExposed, roomVisitPlan } from '../app/state/roomVisit.ts';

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
  assert.equal(roomVisitPlan(session, rows.slice(0, 2), false, true).kind, 'none');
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

test('seeing a prefetched row or the beginning of a tall message cannot clear unread', () => {
  assert.equal(roomTailExposed(100, 600, 610, 40), false);
  assert.equal(roomTailExposed(100, 600, 540, 80), false);
  assert.equal(roomTailExposed(100, 600, 110, 800), false);
  assert.equal(roomTailExposed(100, 600, 150, 0), false);
  assert.equal(roomTailExposed(100, 600, -200, 800), true);
  assert.equal(roomTailExposed(100, 600, 150, 32), true);
});
