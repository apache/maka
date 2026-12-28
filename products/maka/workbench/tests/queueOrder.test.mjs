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
import { queueOrder, visibleQueuedEntries } from '../app/queueOrder.ts';

test('queue moves are adjacent permutations of the complete follow-up lane at one revision', () => {
  const entries = ['a', 'b', 'steer', 'c', 'worker', 'd', 'held', 'e'].map((messageId) => ({
    messageId,
    kind: messageId === 'steer' ? 'steering' : messageId === 'held' ? 'held' : 'followup',
    origin: messageId === 'worker' ? { kind: 'session_completion' } : null,
  }));
  const order = queueOrder({ revision: 7, entries });
  for (const { messageId } of entries) {
    for (const direction of [-1, 1]) {
      const move = { messageId, direction, revision: 7 };
      assert.equal(order.move({ ...move, revision: 6 }), null);
      const result = order.move(move);
      const expected = ['a', 'b', 'c', 'worker', 'd', 'e'];
      const index = expected.indexOf(messageId);
      const next = index + direction;
      if (index < 0 || !expected[next] || [index, next].includes(3)) {
        assert.equal(result, null);
        continue;
      }
      expected.splice(next, 0, ...expected.splice(index, 1));
      assert.deepEqual(result, { kind: 'reorder', messageIds: expected });
    }
  }
});

test('visibleQueuedEntries exposes only user-authored followup/held entries and hides all non-null origins', () => {
  const entries = [
    { messageId: 'user-followup', kind: 'followup', preview: 'u1', origin: null },
    { messageId: 'user-implicit', kind: 'followup', preview: 'u2' },
    { messageId: 'user-held', kind: 'held', preview: 'u3', origin: null },
    { messageId: 'user-steer', kind: 'steering', preview: 's1', origin: null },
    {
      messageId: 'baka-worker',
      kind: 'followup',
      preview: 'worker wake',
      origin: { kind: 'baka_worker', sessionId: 'w1' },
    },
    {
      messageId: 'completion',
      kind: 'followup',
      preview: 'completion wake',
      origin: { kind: 'session_completion', sessionId: 'w1', messageId: 'm1' },
    },
    {
      messageId: 'peer-session',
      kind: 'followup',
      preview: 'session msg',
      origin: {
        kind: 'session',
        execution: { sessionId: 's2', turnId: 't2', runId: 'r2' },
      },
    },
    {
      messageId: 'held-peer',
      kind: 'held',
      preview: 'held peer',
      origin: {
        kind: 'session',
        execution: { sessionId: 's2', turnId: 't3', runId: 'r3' },
      },
    },
    {
      messageId: 'discovery',
      kind: 'followup',
      preview: 'discovery',
      origin: { kind: 'discovery_report', sessionId: 'd1' },
    },
    {
      messageId: 'automation',
      kind: 'followup',
      preview: 'auto',
      origin: { kind: 'automation', automationId: 'a1', title: 'nightly' },
    },
    {
      messageId: 'goal',
      kind: 'followup',
      preview: 'goal',
      origin: { kind: 'goal', goalId: 'g1', objective: 'ship' },
    },
    {
      messageId: 'room',
      kind: 'followup',
      preview: 'room',
      origin: {
        kind: 'room',
        sessionId: 'rm1',
        messageId: 'rm-m1',
        author: { kind: 'human' },
        replyTo: null,
        mentions: [],
      },
    },
    {
      messageId: 'room-space',
      kind: 'followup',
      preview: 'space',
      origin: { kind: 'room_space', roomId: 'rm1', spaceId: 'sp1', seatId: 'seat1' },
    },
    {
      messageId: 'cross-root',
      kind: 'followup',
      preview: 'remote',
      origin: { kind: 'cross_root', rootId: 'r1', sessionId: null, hopCount: 1 },
    },
  ];
  const queue = { revision: 12, entries };
  assert.deepEqual(
    visibleQueuedEntries(queue).map((entry) => entry.messageId),
    ['user-followup', 'user-implicit', 'user-held'],
  );
  assert.deepEqual(visibleQueuedEntries(null), []);

  // Reordering user follow-ups still names the full follow-up lane with baka_worker fixed in place.
  const order = queueOrder({
    revision: 12,
    entries: [entries[0], entries[1], entries[4]],
  });
  assert.equal(order.canMove('baka-worker', -1), false);
  assert.equal(order.canMove('user-implicit', 1), false);
  assert.deepEqual(order.move({ messageId: 'user-followup', direction: 1, revision: 12 }), {
    kind: 'reorder',
    messageIds: ['user-implicit', 'user-followup', 'baka-worker'],
  });
});
