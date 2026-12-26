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
import { familyDetent, familyRows } from '../app/screens/chats/familyRows.ts';

test('short pickers have one compact stop; overflow and constrained layouts get full height', () => {
  assert.equal(familyDetent(1, 844, 1, 0), 'medium');
  assert.equal(familyDetent(3, 844, 1, 0), 'medium');
  assert.equal(familyDetent(4, 844, 1, 0), 'large');
  assert.equal(familyDetent(1, 390, 1, 0), 'large');
  assert.equal(familyDetent(1, 844, 1.5, 0), 'large');
  assert.equal(familyDetent(1, 844, 1, 320), 'large');
});

test('siblings retain their catalog numbers when hiding self and ranking by activity', () => {
  const siblings = [
    { id: 'self', title: 'Review', activity: 'working' },
    { id: 'a', title: 'Review', activity: 'idle' },
    { id: 'b', title: 'Build', activity: 'working' },
    { id: 'c', title: 'Review', activity: 'waiting' },
  ] as const;
  const group = familyRows(siblings, 'self');
  assert.deepEqual(
    group.rows.map((session) => [session.id, group.ordinal(session)]),
    [
      ['c', 3],
      ['b', undefined],
      ['a', 2],
    ],
  );
  assert.equal(group.waiting, 1);
  assert.equal(group.running, 1);
});

test('a waiting conversation at the end of a long catalog moves up without losing the last idle row', () => {
  const sessions = Array.from({ length: 1000 }, (_, index) => ({
    id: String(index),
    title: 'Worker',
    activity: 'idle' as const,
  }));
  const last = { id: 'next', title: 'Review', activity: 'waiting' } as const;
  const group = familyRows([...sessions, last], 'parent');
  assert.deepEqual(group.rows, [last, ...sessions]);
});
