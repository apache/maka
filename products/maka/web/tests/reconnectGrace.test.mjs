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
import { decideReconnectAction, RECONNECT_DELAYS_MS } from '../src/lib/reconnectGrace.ts';

test('reconnectGrace retries transiently disconnected sockets within the 3-5s window before downgrading', () => {
  const totalGrace = RECONNECT_DELAYS_MS.reduce((sum, ms) => sum + ms, 0);
  assert.ok(totalGrace >= 3000 && totalGrace <= 5000, `unexpected grace window: ${totalGrace}ms`);

  let attempt = 0;
  for (const expectedDelay of RECONNECT_DELAYS_MS) {
    const step = decideReconnectAction('disconnected', attempt);
    assert.deepEqual(step, {
      kind: 'reconnect',
      delayMs: expectedDelay,
      nextAttempt: attempt + 1,
    });
    attempt = step.nextAttempt;
  }

  assert.deepEqual(decideReconnectAction('disconnected', attempt), {
    kind: 'downgrade',
    code: 'disconnected',
  });
});

test('reconnectGrace immediately downgrades definite offline and revoked errors', () => {
  assert.deepEqual(decideReconnectAction('host_offline', 0), {
    kind: 'downgrade',
    code: 'host_offline',
  });
  assert.deepEqual(decideReconnectAction('host_revoked', 0), {
    kind: 'downgrade',
    code: 'host_revoked',
  });
});
