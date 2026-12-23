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
import { queueOrder } from '../app/queueOrder.ts';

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
