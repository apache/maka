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
import { createBotTranscriptCore, shouldAcknowledgeBotReply } from '../app/botTranscriptCore.ts';
import { historyFollowPosition, historyFollowTail, roomOnlyTurns } from '../app/history.ts';

const SESSION = 'bot-session';
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

const row = (id, text, sequence, extra = {}) => ({
  key: `live:${sequence}/body`,
  messageId: id,
  field: 'body',
  role: 'assistant',
  text,
  position: { kind: 'live', sequence, itemIndex: 0 },
  order: { path: [sequence], itemIndex: 0 },
  fragments: [{ offset: 0, text }],
  ...extra,
});

test('outboxStatus tracks initial Bot outbox sync lifecycle from loading to ready or failed', async () => {
  let releasePage;
  const botHost = {
    query: async (_endpoint, _method, input) => {
      if (input.limit === 0) return { sessionId: SESSION, isBot: true, through: 1, messages: [] };
      return await new Promise((resolve) => {
        releasePage = () =>
          resolve({
            sessionId: SESSION,
            isBot: true,
            through: 1,
            messages: [
              {
                sequence: 1,
                messageId: 'm1',
                index: 0,
                text: 'Ready reply',
                at: 1,
                turnId: 'turn-1',
              },
            ],
          });
      });
    },
    subscribe: async () => ({
      next: () => new Promise(() => {}),
      close: async () => {},
    }),
  };
  const botCore = createBotTranscriptCore(
    botHost,
    SESSION,
    () => {},
    undefined,
    () => SESSION,
  );
  await settle();
  assert.equal(botCore.outboxStatus(), 'loading');
  releasePage();
  await settle();
  await settle();
  assert.equal(botCore.outboxStatus(), 'ready');
  assert.deepEqual(
    botCore.forTurn('turn-1').map((entry) => entry.text),
    ['Ready reply'],
  );
  botCore.close();

  const failingCore = createBotTranscriptCore(
    {
      query: async () => {
        throw new Error('persistent failure');
      },
      subscribe: async () => ({
        next: () => new Promise(() => {}),
        close: async () => {},
      }),
    },
    SESSION,
    () => {},
    async () => {},
    () => SESSION,
  );
  for (let i = 0; i < 10; i++) await settle();
  assert.equal(failingCore.outboxStatus(), 'failed');
  failingCore.close();
});

test('bot chat follow tail preserves host-origin anchor and closedStarts never skips past tail', () => {
  const direct = row('u-1', 'Direct', 10, {
    role: 'user',
    field: 'body',
    turnId: 'turn-1',
    fragments: [{ offset: 0, text: 'Direct' }],
  });
  const workerAnchor = row('u-2', 'Worker report', 20, {
    role: 'user',
    field: 'body',
    turnId: 'turn-2',
    origin: { kind: 'bot_worker', sessionId: 'worker-1' },
    fragments: [{ offset: 0, text: 'Worker report' }],
  });

  // Ordinary chat skips activity user rows, while Bot Chat keeps SendUser host-origin anchors.
  assert.equal(historyFollowTail([direct, workerAnchor], 'chat', false), direct);
  assert.equal(historyFollowTail([direct, workerAnchor], 'chat', true), workerAnchor);

  // closedStarts after the loaded tail must not jump past intervening rows.
  assert.deepEqual(historyFollowPosition(direct, [], [25]), {
    kind: 'after',
    cursor: { position: direct.position, field: 'body', offset: 0 },
  });
  // closedStarts at or before the loaded tail re-reads from that earlier start seat.
  assert.deepEqual(historyFollowPosition(workerAnchor, [], [15]), {
    kind: 'event',
    sequence: 15,
  });
  // Without a loaded tail, follow starts from the beginning rather than skipping ahead.
  assert.deepEqual(historyFollowPosition(undefined, [], [25]), { kind: 'start' });
});

test('roomOnlyTurns identifies turns initiated solely by a Room while preserving direct and mixed turns', () => {
  const directUser = row('d1', 'Hi', 1, { role: 'user', field: 'body', turnId: 'direct' });
  const roomOnlyUser = row('r1', 'From room', 2, {
    role: 'user',
    field: 'body',
    turnId: 'room-only',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-1', author: { kind: 'human' } },
  });
  const mixedDirect = row('m1', 'Direct start', 3, {
    role: 'user',
    field: 'body',
    turnId: 'mixed',
  });
  const mixedRoom = row('m2', 'Interleaved room', 4, {
    role: 'user',
    field: 'body',
    turnId: 'mixed',
    origin: { kind: 'room', sessionId: 'room-1', messageId: 'rm-2', author: { kind: 'human' } },
  });
  const sessionUser = row('s1', 'From session', 5, {
    role: 'user',
    field: 'body',
    turnId: 'from-session',
    origin: { kind: 'session', execution: { sessionId: 'other' } },
  });

  const hidden = roomOnlyTurns([directUser, roomOnlyUser, mixedDirect, mixedRoom, sessionUser]);
  assert.deepEqual([...hidden], ['room-only']);
});

test('shouldAcknowledgeBotReply clears unread at or past the latest reply and when pushed above history tail', () => {
  const base = {
    latest: { turnId: 'turn-reply', at: 1000 },
    displayKeys: ['row/1', 'bot/turn-reply', 'quiet/2', 'quiet/3'],
    visibleRows: new Set(['bot/turn-reply']),
    reading: 'chat',
    ready: true,
    atHistoryTail: true,
    historyFollowPaused: false,
    innerReaderOpen: false,
    historyBelow: false,
    navigating: false,
    running: false,
    outboxReady: true,
    hasTurnInHistory: true,
    hasOlderHistory: false,
    earliestRowTimestamp: 900,
  };

  // Directly visible reply acknowledges.
  assert.equal(shouldAcknowledgeBotReply(base), true);
  // Scrolled past the reply into subsequent quiet turns at the bottom still acknowledges.
  assert.equal(
    shouldAcknowledgeBotReply({ ...base, visibleRows: new Set(['quiet/2', 'quiet/3']) }),
    true,
  );
  // Scrolled up above the reply does not prematurely acknowledge.
  assert.equal(shouldAcknowledgeBotReply({ ...base, visibleRows: new Set(['row/1']) }), false);
  // Trajectory view does not acknowledge unseen Bot Chat replies.
  assert.equal(shouldAcknowledgeBotReply({ ...base, reading: 'trajectory' }), false);

  // Reply pushed above the loaded history tail window by subsequent quiet/room turns
  // acknowledges once the user reaches the bottom of the tail.
  assert.equal(
    shouldAcknowledgeBotReply({
      ...base,
      latest: { turnId: 'turn-older', at: 500 },
      displayKeys: ['quiet/10', 'quiet/11'],
      visibleRows: new Set(['quiet/11']),
      hasTurnInHistory: false,
      hasOlderHistory: true,
      earliestRowTimestamp: 900,
    }),
    true,
  );

  // Brand-new outbox reply whose turn has not yet arrived in history does not prematurely acknowledge.
  assert.equal(
    shouldAcknowledgeBotReply({
      ...base,
      latest: { turnId: 'turn-brand-new', at: 2000 },
      displayKeys: ['quiet/10', 'quiet/11'],
      visibleRows: new Set(['quiet/11']),
      hasTurnInHistory: false,
      hasOlderHistory: true,
      earliestRowTimestamp: 900,
    }),
    false,
  );
});
