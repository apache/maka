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
  decideReconnectAction,
  RECONNECT_DELAYS_MS,
  RECONNECT_GRACE_MS,
} from '../src/lib/reconnectGrace.ts';

test('reconnectGrace schedules all retries strictly before the hard deadline with handshake lead time', () => {
  assert.ok(
    RECONNECT_GRACE_MS >= 3000 && RECONNECT_GRACE_MS <= 5000,
    `unexpected grace window: ${RECONNECT_GRACE_MS}ms`,
  );

  let attempt = 0;
  let elapsed = 0;
  for (const expectedDelay of RECONNECT_DELAYS_MS) {
    const step = decideReconnectAction('disconnected', attempt, elapsed);
    assert.deepEqual(step, {
      kind: 'reconnect',
      delayMs: expectedDelay,
      nextAttempt: attempt + 1,
    });
    elapsed += expectedDelay;
    attempt = step.nextAttempt;
  }

  // Final retry fired well before the deadline (~3.2s vs 4.2s), leaving handshake lead time.
  assert.ok(
    RECONNECT_GRACE_MS - elapsed >= 800,
    `final retry must leave handshake window before deadline (elapsed=${elapsed}ms)`,
  );

  // If the final attempt fails with less than stepDelay + lead time left, wait for the deadline
  // instead of downgrading early or scheduling a retry that collides with the deadline.
  assert.deepEqual(decideReconnectAction('disconnected', attempt, elapsed), {
    kind: 'wait_deadline',
  });
});

test('reconnectGrace keeps retrying before deadline even after early online-triggered failures', () => {
  // Even if attempt >= delays.length due to an early online event at 2.3s, do not downgrade early:
  // schedule another retry if there is still enough room before the 4.2s deadline.
  assert.deepEqual(decideReconnectAction('disconnected', 3, 2300), {
    kind: 'reconnect',
    delayMs: RECONNECT_DELAYS_MS[RECONNECT_DELAYS_MS.length - 1],
    nextAttempt: 4,
  });

  // Once the deadline actually elapses, downgrade immediately.
  assert.deepEqual(decideReconnectAction('disconnected', 0, RECONNECT_GRACE_MS), {
    kind: 'downgrade',
    code: 'disconnected',
  });
});

test('reconnectGrace immediately downgrades definite offline and revoked errors', () => {
  assert.deepEqual(decideReconnectAction('host_offline', 0, 0), {
    kind: 'downgrade',
    code: 'host_offline',
  });
  assert.deepEqual(decideReconnectAction('host_revoked', 0, 0), {
    kind: 'downgrade',
    code: 'host_revoked',
  });
});
