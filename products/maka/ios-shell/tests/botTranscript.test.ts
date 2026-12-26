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
  botBefore,
  botRows,
  prependBotPage,
  visibleBotRead,
  watchBotTail,
  type BotWindow,
} from '../app/screens/chats/botTranscript.ts';

const head = { sessionId: 'baka', readThrough: 1, through: 3 };
const messages = [
  { sequence: 2, turnId: 'turn', text: 'First' },
  { sequence: 3, turnId: 'turn', text: 'Second' },
];

test('a second publication in a visible turn needs its own visibility event', () => {
  const [first, second] = botRows(7, messages).get('turn')!;
  assert.equal(visibleBotRead(7, 'baka', head, []), undefined);
  assert.equal(visibleBotRead(7, 'baka', head, [first]), undefined);
  assert.equal(visibleBotRead(7, 'baka', head, [second]), 3);
  assert.equal(visibleBotRead(7, 'baka', { ...head, through: 4 }, [second]), undefined);
});

test('reconnect, replacement and the read receipt invalidate old visibility', () => {
  const visible = botRows(7, messages).get('turn')!;
  assert.equal(visibleBotRead(8, 'baka', head, visible), undefined);
  assert.equal(visibleBotRead(7, 'other', head, visible), undefined);
  assert.equal(visibleBotRead(7, 'baka', { ...head, readThrough: 3 }, visible), undefined);
});

test('no phantom read row for empty or unanchored publications', () => {
  const rows = botRows(7, [
    { sequence: 1, turnId: null, text: 'No turn' },
    { sequence: 2, turnId: 'turn', text: ' ' },
    {
      sequence: 3,
      turnId: 'turn',
      text: '',
      attachments: [
        { id: 'a', name: 'report.pdf', kind: 'pdf', bytes: 42, mimeType: 'application/pdf' },
      ],
    },
  ]);
  assert.deepEqual(
    rows.get('turn')?.map(({ text }) => text),
    ['report.pdf'],
  );
});

function publications(first: number, last: number, through = last): BotWindow {
  return {
    sessionId: 'baka',
    through,
    readThrough: 0,
    nextBefore: first === 1 ? null : first,
    messages: Array.from({ length: last - first + 1 }, (_, i) => {
      const sequence = first + i;
      return {
        sequence,
        turnId: 't' + sequence,
        messageId: 'm' + sequence,
        index: 0,
        text: 'message ' + sequence,
        at: sequence * 10,
      };
    }),
  };
}

const live = { kind: 'live' } as const;
const fullHistory = [{ position: live, timestamp: 10 }];

test('older history covers 250 publications in order, including a split turn at the boundary', () => {
  const tail = publications(151, 250);
  assert.equal(botBefore(tail, [{ position: live, timestamp: 1520 }]), undefined);
  assert.equal(botBefore(tail, [{ position: { kind: 'snapshot' }, timestamp: 1 }]), undefined);
  assert.equal(botBefore(tail, [{ position: live, turnId: 't151' }]), 151);
  const history = [{ position: live, timestamp: 1550, timing: { startedAt: 1510 } }];
  const expanded = prependBotPage(tail, botBefore(tail, history)!, publications(51, 150, 250));
  assert.equal(botBefore(expanded, history), undefined);
  const earlier = [{ position: live, timestamp: 10 }, ...history];
  const all = prependBotPage(expanded, botBefore(expanded, earlier)!, publications(1, 50, 250));
  assert.equal(botBefore(all, earlier), undefined);
  assert.deepEqual(all.messages, publications(1, 250).messages);
});

test('an older response merges against the live tail without moving the read cursor or row keys', () => {
  const tail = publications(101, 200);
  const anchor = botRows(4, tail.messages).get('t101')![0];
  const visible = botRows(4, tail.messages).get('t200')!;
  const refreshed = publications(102, 201);
  refreshed.readThrough = 200;
  const update = watchBotTail(tail, refreshed, fullHistory);
  const merged = prependBotPage(update, 101, publications(1, 100, 200));
  assert.deepEqual(merged.messages, publications(1, 201).messages);
  assert.equal(merged.readThrough, 200);
  const rows = botRows(4, merged.messages);
  assert.deepEqual(rows.get('t101'), [anchor]);
  assert.equal(visibleBotRead(4, 'baka', merged, visible), undefined);
  assert.equal(visibleBotRead(4, 'baka', merged, rows.get('t201')!), 201);
  assert.deepEqual(watchBotTail(merged, refreshed, fullHistory), merged);
  assert.equal(watchBotTail(merged, refreshed, [{ position: live, timestamp: 2000 }]), refreshed);
});

test('coalesced watches bridge gaps without removing the old anchor or duplicating overlap', () => {
  const tail = publications(51, 150);
  const jump = watchBotTail(tail, publications(221, 320), fullHistory);
  assert.equal(jump.messages[0].sequence, 51);
  assert.equal(jump.nextBefore, 221);
  assert.equal(prependBotPage(jump, 51, publications(1, 50)), jump);
  const bridged = prependBotPage(jump, 221, publications(121, 220, 320));
  assert.deepEqual(bridged.messages, publications(51, 320).messages);
  const all = prependBotPage(bridged, 121, publications(21, 120, 320));
  assert.deepEqual(all.messages, publications(21, 320).messages);
});

test('a sparse outbox follows the host cursor and rejects a stuck page or replaced Bot', () => {
  const latest = publications(301, 400);
  const sparse = prependBotPage(latest, 301, publications(1, 12, 400));
  assert.equal(sparse.messages.length, 112);
  assert.equal(sparse.nextBefore, null);
  assert.throws(() => prependBotPage(latest, 301, latest), /did not advance/);
  const replacement = { ...publications(1, 2), sessionId: 'replacement' };
  assert.equal(watchBotTail(latest, replacement, fullHistory), replacement);
  assert.equal(prependBotPage(latest, 301, replacement), latest);
});
