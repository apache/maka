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
import { createChatSearch, type SearchRow } from '../app/state/chatSearch.ts';

const turn = (key: string, text: string): SearchRow => ({
  kind: 'agent',
  key,
  bodies: [{ key, text }],
});
const room = (key: string, text: string, deletedAt?: number): SearchRow => ({
  kind: 'room',
  key,
  message: { content: { text }, deletedAt },
});

test('start at the newest hit and wrap in both directions, including within a body', () => {
  const search = createChatSearch('MaKa');
  const latest = search.update([turn('user', 'MAKA'), turn('reply', 'maka and Maka')]);
  assert.deepEqual(latest, { key: 'reply', rowKey: 'reply', index: 1, position: 3, total: 3 });
  const first = search.move(1);
  assert.deepEqual(first, { key: 'user', rowKey: 'user', index: 0, position: 1, total: 3 });
  assert.deepEqual(search.move(-1), latest);
  assert.deepEqual(search.move(-1), { ...latest, position: 2 });
  assert.deepEqual(search.move(-1), first);
});

test('a prepend and live append keep the selected occurrence even as assistant turns regroup', () => {
  const search = createChatSearch('yes');
  const body = { key: 'answer', text: 'yes yes yes' };
  search.update([turn(body.key, body.text)]);
  search.move(-1);
  const hit = search.update([
    turn('prompt', 'yes'),
    {
      kind: 'agent',
      key: 'tail',
      bodies: [{ key: 'early', text: 'yes' }, body, { key: 'tail', text: 'yes' }],
    },
    turn('live', 'yes'),
  ]);
  assert.deepEqual(hit, { key: 'answer', rowKey: 'tail', index: 1, position: 4, total: 7 });
  assert.equal(search.move(1)?.position, 5);
  assert.equal(search.move(1)?.key, 'tail');
});

test('Room searches visible mention text, ignores deleted messages and tracks edits', () => {
  const search = createChatSearch('maka');
  const message = room('post', '[@Maka](maka://session/one)');
  const deleted = room('removed', 'Maka', 1);
  assert.deepEqual(search.update([deleted, message]), {
    key: 'post',
    rowKey: 'post',
    index: 1,
    position: 1,
    total: 1,
  });
  assert.equal(search.update([room('previous', 'maka'), deleted, message])?.position, 2);
  assert.equal(search.update([room('post', 'edited')]), null);
  assert.equal(search.move(-1), null);
});

test('empty queries, skeletons and misses do not select a row; history can supply the first hit', () => {
  const rows: SearchRow[] = [
    { kind: 'agent', key: 'work', bodies: [] },
    turn('reply', 'hello world'),
  ];
  for (const query of ['', '   ', 'unknown']) {
    const search = createChatSearch(query);
    assert.equal(search.update(rows), null);
    assert.equal(search.move(1), null);
  }
  const search = createChatSearch('历史');
  assert.equal(search.update(rows), null);
  assert.equal(search.update([turn('early', '历史'), ...rows])?.key, 'early');
});
