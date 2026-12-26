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
import { retainAvailable } from '../app/screens/chats/selectionSnapshot.ts';

test('evicted, ineligible and changed selections are removed without replacing snapshots', () => {
  const a = { id: 'a', text: 'one' };
  const b = { id: 'b', text: 'two' };
  const c = { id: 'c', text: 'three' };
  const picked = new Map([
    ['a', a],
    ['b', b],
    ['c', c],
  ]);
  const rows = [
    { id: 'new', text: 'other' },
    { id: 'b', text: 'updated' },
    { id: 'a', text: 'one' },
  ];
  const retained = retainAvailable(
    picked,
    (key) => rows.find((row) => row.id === key),
    (old, current) => old.text === current.text,
  );
  assert.deepEqual([...retained.keys()], ['a']);
  assert.equal(retained.get('a'), a);
  assert.equal(picked.size, 3);
});

test('selection follows IDs when inserting or reordering rows, but not lost eligibility', () => {
  const a = { id: 'a', quotable: true };
  const b = { id: 'b', quotable: true };
  const picked = new Map([
    ['b', b],
    ['a', a],
  ]);
  const current = new Map([
    ['a', { ...a }],
    ['c', { id: 'c', quotable: true }],
    ['b', { ...b, quotable: false }],
  ]);
  const retained = retainAvailable(
    picked,
    (id) => current.get(id),
    (old, next) => !old.quotable || next.quotable,
  );
  assert.deepEqual([...retained.keys()], ['a']);
  assert.equal(retained.get('a'), a);
});
