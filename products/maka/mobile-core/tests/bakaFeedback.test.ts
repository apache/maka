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
  bakaReconnectPrimary,
  connectionAnnouncements,
  connectionFeedback,
  type Feedback,
} from '../app/screens/chats/bakaFeedback.ts';

test('only recovery announces Connected; repeated phases stay quiet', () => {
  const spoken: string[] = [];
  const update = connectionAnnouncements((message) => spoken.push(message));
  update(true, 'Connected');
  update(true, 'Connected');
  assert.deepEqual(spoken, []);
  update(false, 'Offline');
  update(false, 'Directory');
  update(false, 'Directory');
  update(false, 'Host');
  update(true, 'Connected');
  update(true, 'Connected');
  assert.deepEqual(spoken, ['Offline', 'Directory', 'Host', 'Connected']);
});

test('brief outages stay quiet; retries share a delay and a minimum visible interval', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  const seen: Feedback[] = [];
  const update = connectionFeedback(
    (value) => {
      if (seen.at(-1) !== value) seen.push(value);
    },
    { feedbackDelay: 300, feedbackMin: 500, confirmation: 800 },
  );
  let cancel = update('Mac', 'connecting');
  t.mock.timers.tick(300);
  cancel();
  cancel = update('Mac', 'online');
  t.mock.timers.tick(1000);
  assert.deepEqual(seen, ['online']);

  cancel();
  cancel = update('Mac', 'offline');
  t.mock.timers.tick(100);
  cancel();
  cancel = update('Mac', 'reconnecting');
  t.mock.timers.tick(201);
  assert.equal(seen.at(-1), 'reconnecting');
  cancel();
  cancel = update('Mac', 'online');
  t.mock.timers.tick(499);
  assert.equal(seen.at(-1), 'reconnecting');
  t.mock.timers.tick(1);
  assert.equal(seen.at(-1), 'confirmed');
  t.mock.timers.tick(800);
  assert.deepEqual(seen, ['online', 'reconnecting', 'confirmed', 'online']);

  cancel();
  cancel = update('Mac', 'connecting');
  t.mock.timers.tick(301);
  cancel();
  cancel = update('Mac', 'offline');
  t.mock.timers.tick(499);
  assert.equal(seen.at(-1), 'connecting');
  t.mock.timers.tick(1);
  assert.equal(seen.at(-1), 'offline');

  cancel();
  cancel = update('Mac', 'connecting');
  assert.equal(seen.at(-1), 'connecting');
  t.mock.timers.tick(200);
  cancel();
  cancel = update('Mac', 'error');
  t.mock.timers.tick(299);
  assert.equal(seen.at(-1), 'connecting');
  t.mock.timers.tick(1);
  assert.equal(seen.at(-1), 'error');
  cancel();
});

test('selection resets pending delays and holds; removing the last host stops feedback', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  const seen: Feedback[] = [];
  const update = connectionFeedback(
    (value) => {
      if (seen.at(-1) !== value) seen.push(value);
    },
    { feedbackDelay: 300, feedbackMin: 500, confirmation: 800 },
  );
  let cancel = update('Mac', 'reconnecting');
  t.mock.timers.tick(200);
  cancel();
  cancel = update('Studio', 'offline');
  assert.deepEqual(seen, ['online', 'offline']);
  t.mock.timers.tick(1000);
  assert.equal(seen.at(-1), 'offline');
  cancel();
  cancel = update('Studio', 'connecting');
  assert.equal(seen.at(-1), 'connecting');
  cancel();
  cancel = update('Mac', 'error');
  assert.equal(seen.at(-1), 'error');
  cancel();
  cancel = update('Mac', 'reconnecting');
  assert.equal(seen.at(-1), 'reconnecting');
  cancel();
  cancel = update(undefined, 'online');
  assert.equal(seen.at(-1), 'online');
  t.mock.timers.tick(1000);
  assert.equal(seen.at(-1), 'online');
  cancel();
});

test('reconnect keeps its action during an attempt and a draft keeps the disabled send arrow', () => {
  assert.equal(bakaReconnectPrimary('error', false, false, true), 'reconnect');
  assert.equal(bakaReconnectPrimary('reconnecting', false, false, false), 'reconnecting');
  assert.equal(bakaReconnectPrimary('reconnecting', false, true, false), undefined);
  assert.equal(bakaReconnectPrimary('offline', false, true, true), undefined);
  assert.equal(bakaReconnectPrimary('online', true, false, false), undefined);
});

test('steady errors are distinct from offline but brief failures stay quiet', (t) => {
  t.mock.timers.enable({ apis: ['Date', 'setTimeout'] });
  let value: Feedback | undefined;
  const update = connectionFeedback((v) => (value = v), {
    feedbackDelay: 300,
    feedbackMin: 500,
    confirmation: 800,
  });
  const initial = update('Mac', 'online');
  initial();
  const cancel = update('Mac', 'error');
  t.mock.timers.tick(300);
  assert.equal(value, 'online');
  t.mock.timers.tick(1);
  assert.equal(value, 'error');
  cancel();
});
