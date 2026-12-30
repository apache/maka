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
import { connectionFeedback, type Feedback } from '../app/screens/chats/bakaFeedback.ts';

test('brief outages stay quiet; retries share a delay and a minimum visible interval', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  const seen: Feedback[] = [];
  const update = connectionFeedback(
    (value) => {
      if (seen.at(-1) !== value) seen.push(value);
    },
    { feedbackDelay: 300, feedbackMin: 500, confirmation: 800 },
  );
  let cancel = update('connecting');
  t.mock.timers.tick(300);
  cancel();
  cancel = update('online');
  t.mock.timers.tick(1000);
  assert.deepEqual(seen, ['online']);

  cancel();
  cancel = update('offline');
  t.mock.timers.tick(100);
  cancel();
  cancel = update('reconnecting');
  t.mock.timers.tick(201);
  assert.equal(seen.at(-1), 'reconnecting');
  cancel();
  cancel = update('online');
  t.mock.timers.tick(499);
  assert.equal(seen.at(-1), 'reconnecting');
  t.mock.timers.tick(1);
  assert.equal(seen.at(-1), 'confirmed');
  t.mock.timers.tick(800);
  assert.deepEqual(seen, ['online', 'reconnecting', 'confirmed', 'online']);

  cancel();
  cancel = update('connecting');
  t.mock.timers.tick(301);
  cancel();
  cancel = update('offline');
  t.mock.timers.tick(499);
  assert.equal(seen.at(-1), 'connecting');
  t.mock.timers.tick(1);
  assert.equal(seen.at(-1), 'offline');

  cancel();
  cancel = update('reconnecting');
  t.mock.timers.tick(200);
  cancel();
  t.mock.timers.tick(1000);
  assert.equal(seen.at(-1), 'offline');
});
