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
import { notificationNoticeFor, shouldCompleteWorkingExit } from '../app/notificationRules.ts';

const row = (overrides = {}) => ({
  id: 'session',
  kind: 'agent',
  activity: 'idle',
  hasUnread: false,
  tailMessageId: 'm-1',
  unreadCount: 0,
  ...overrides,
});

test('a waiting Room still notifies on unread growth', () => {
  const before = row({ kind: 'room', activity: 'idle', unreadCount: 0 });
  const session = row({
    kind: 'room',
    activity: 'waiting',
    hasUnread: true,
    unreadCount: 1,
    tailMessageId: 'm-2',
  });
  const previous = new Map([[before.id, before]]);
  assert.deepEqual(notificationNoticeFor(session, before, previous, new Map()), {
    kind: 'idle',
  });
});

test('a waiting agent still uses the waiting notice path', () => {
  const before = row({ activity: 'working' });
  const session = row({ activity: 'waiting' });
  const previous = new Map([[before.id, before]]);
  assert.deepEqual(notificationNoticeFor(session, before, previous, new Map()), {
    kind: 'waiting',
  });
});

test('a Room leaving active_or_unread after working does not emit a completion notice', () => {
  const before = row({ kind: 'room', activity: 'working' });
  const seen = new Map();
  assert.equal(
    shouldCompleteWorkingExit(before, seen, null, () => false),
    false,
  );
  assert.equal(
    shouldCompleteWorkingExit(row({ activity: 'working' }), seen, null, () => false),
    true,
  );
});
