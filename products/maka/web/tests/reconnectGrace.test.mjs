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

test('reconnectGrace retries transiently disconnected sockets within the 3-5s hard deadline', () => {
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

  assert.deepEqual(decideReconnectAction('disconnected', attempt, elapsed), {
    kind: 'downgrade',
    code: 'disconnected',
  });
});

test('reconnectGrace clamps retry delay to remaining deadline and downgrades once elapsed', () => {
  assert.deepEqual(decideReconnectAction('disconnected', 1, RECONNECT_GRACE_MS - 300), {
    kind: 'reconnect',
    delayMs: 300,
    nextAttempt: 2,
  });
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
