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
  canMoveSearch,
  chatSearchKeyScope,
  createChatSearch,
  readingGutter,
  transcriptInsets,
  type SearchRow,
} from '../app/state/chatSearch.ts';

import { refreshRoomWindow } from '../app/state/roomDraft.ts';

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

test('chat search only captures editing shortcuts in its own visible field', () => {
  const chat = { unobstructed: true, focused: true };
  assert.equal(chatSearchKeyScope(chat), 'always');
  assert.equal(chatSearchKeyScope({ ...chat, focused: false }), 'notEditing');
  assert.equal(chatSearchKeyScope({ ...chat, unobstructed: false }), undefined);
  assert.equal(chatSearchKeyScope({ ...chat, covered: true }), undefined);
});

test('Room plugin space and space picker block search even with retained chat focus', () => {
  const chat = { unobstructed: true, focused: true };
  const room = { pluginSpaceActive: false, spacesOpen: false };
  assert.equal(chatSearchKeyScope({ ...chat, room }), 'always');
  assert.equal(
    chatSearchKeyScope({ ...chat, room: { ...room, pluginSpaceActive: true } }),
    undefined,
  );
  assert.equal(chatSearchKeyScope({ ...chat, room: { ...room, spacesOpen: true } }), undefined);
});

test('match navigation becomes available only with a second matching row', () => {
  const search = createChatSearch('needle');
  const rows = [turn('one', 'needle needle')];
  assert.equal(canMoveSearch(search.update(rows)!.total), false);
  assert.equal(canMoveSearch(search.update([...rows, turn('two', 'needle')])!.total), true);
});

test('search reserves the safe area and measured bar once, even in a Room history window', () => {
  const room = { safeTop: 59, contextHeight: 26, roomHeader: true };
  assert.deepEqual(transcriptInsets(room), { overlayTop: 65, headerTop: 97, listTop: 8 });
  for (const roomHeader of [false, true]) {
    const options = { ...room, roomHeader };
    assert.deepEqual(transcriptInsets({ ...options, searchHeight: 48 }), {
      overlayTop: 65,
      headerTop: null,
      listTop: 119,
    });
    assert.equal(transcriptInsets({ ...options, searchHeight: 92 }).listTop, 163);
    assert.equal(transcriptInsets({ ...options, searchHeight: 0 }).listTop, 71);
  }
});

test('reading keeps the first row steady when a task pin disappears, until return or reflow', () => {
  const viewport = { width: 390, height: 844, scale: 1, safeTop: 101 };
  const layout = (contextHeight: number) =>
    transcriptInsets({ safeTop: viewport.safeTop, contextHeight, roomHeader: false });
  const task = { ...viewport, listTop: layout(47).listTop };
  const offline = { ...viewport, listTop: layout(13).listTop };
  const start = readingGutter(undefined, task);
  const dropped = readingGutter(start, offline);
  assert.equal(dropped?.listTop, 160);
  assert.equal(readingGutter(dropped, task)?.listTop, 160);
  const returned = readingGutter(dropped, undefined);
  assert.equal(readingGutter(returned, offline)?.listTop, 126);
  for (const change of [{ width: 844, height: 390 }, { scale: 1.5 }, { safeTop: 90 }]) {
    const resized = { ...offline, ...change, listTop: 135 };
    assert.equal(readingGutter(dropped, resized)?.listTop, 135);
  }
});

test('a Room refresh keeps the selected earlier hit, cursor and participants', () => {
  const earlier = { id: 'older', sequence: 2, content: { text: 'needle' } };
  const anchor = { id: 'anchor', sequence: 3, content: { text: 'needle' } };
  const loaded = {
    items: [earlier, anchor],
    before: 'older',
    participants: [{ sessionId: 'old' }, { sessionId: 'peer', name: 'before' }],
  };
  const rows = (items: typeof loaded.items) =>
    items.map((item) => room(item.id, item.content.text));
  const search = createChatSearch('needle');
  search.update(rows(loaded.items));
  assert.equal(search.move(-1)?.rowKey, 'older');
  const page = refreshRoomWindow(loaded, {
    items: [
      { ...anchor, content: { text: 'edited' } },
      { ...anchor, id: 'new', sequence: 4 },
    ],
    before: 'anchor',
    participants: [{ sessionId: 'peer', name: 'after' }],
  });
  assert.equal(page.before, 'older');
  assert.deepEqual(page.participants, [{ sessionId: 'old' }, { sessionId: 'peer', name: 'after' }]);
  assert.deepEqual(
    page.items.map((item) => item.id),
    ['older', 'anchor', 'new'],
  );
  assert.deepEqual(search.update(rows(page.items)), {
    key: 'older',
    rowKey: 'older',
    index: 0,
    position: 1,
    total: 2,
  });
});

test('a long message with five occurrences is one stop, including in Room', () => {
  const text = ('Maka' + ' '.repeat(1000)).repeat(5);
  for (const row of [turn('long', text), room('long', text)]) {
    const search = createChatSearch('MaKa');
    const only = search.update([row]);
    assert.deepEqual(only, { key: 'long', rowKey: 'long', index: 0, position: 1, total: 1 });
    assert.deepEqual(search.move(1), only);
    assert.deepEqual(search.move(-1), only);
  }
});

test('start at the newest matching message and wrap to a different row in either direction', () => {
  const search = createChatSearch('MaKa');
  const latest = search.update([
    turn('user', 'MAKA'),
    turn('gap', 'none'),
    turn('reply', 'maka and Maka'),
  ]);
  assert.deepEqual(latest, { key: 'reply', rowKey: 'reply', index: 2, position: 2, total: 2 });
  const first = search.move(1);
  assert.deepEqual(first, { key: 'user', rowKey: 'user', index: 0, position: 1, total: 2 });
  assert.deepEqual(search.move(-1), latest);
  assert.deepEqual(search.move(-1), first);
  assert.deepEqual(search.move(1), latest);
});

test('prepend and live append preserve a selected message even as assistant bodies regroup', () => {
  const search = createChatSearch('yes');
  const body = { key: 'answer', text: 'yes yes yes' };
  const last = turn('last', 'yes');
  search.update([turn(body.key, body.text), last]);
  search.move(-1);
  const hit = search.update([
    turn('prompt', 'yes'),
    {
      kind: 'agent',
      key: 'tail',
      bodies: [{ key: 'early', text: 'yes' }, body, { key: 'tail', text: 'yes' }],
    },
    last,
    turn('live', 'yes'),
  ]);
  assert.deepEqual(hit, { key: 'answer', rowKey: 'tail', index: 1, position: 2, total: 4 });
  assert.equal(search.move(1)?.key, 'last');
  assert.equal(search.move(-1)?.key, 'answer');
  assert.equal(search.move(-1)?.key, 'prompt');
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

test('a truncated message can become a match and disappear without leaving a stale jump', () => {
  const search = createChatSearch('needle');
  const tail = turn('tail', 'dle');
  assert.equal(search.update([tail]), null);
  const restored = turn('tail', 'needle');
  assert.equal(search.update([turn('earlier', 'prefix'), restored])?.index, 1);
  assert.equal(search.update([tail]), null);
  assert.equal(search.move(-1), null);
  assert.equal(search.move(1), null);
  assert.equal(search.update([restored])?.index, 0);
});

test('a deleted Room hit cannot be revisited after loading earlier messages', () => {
  const search = createChatSearch('match');
  const first = room('first', 'match');
  const last = room('last', 'match');
  search.update([first, last]);
  assert.equal(search.move(-1)?.key, 'first');
  const rows = [room('older', 'match'), room('first', 'match', 1), last];
  assert.deepEqual(search.update(rows), {
    key: 'last',
    rowKey: 'last',
    index: 2,
    position: 2,
    total: 2,
  });
  assert.equal(search.move(-1)?.key, 'older');
  assert.equal(search.move(1)?.key, 'last');
});
