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
import { mergeHostSyncError, retryHostNotice } from '../app/state/hostNotices.ts';

test('sync and search failures share one root-scoped notice owner', () => {
  const timeout = {
    kind: 'failed' as const,
    error: 'nsh/host: ios.hostQuery timed out after 30000 ms',
  };
  assert.equal(mergeHostSyncError(timeout, timeout.error), timeout);
  assert.equal(mergeHostSyncError(timeout, 'another failure on the same root'), timeout);
});

test('retry refreshes sessions and every failed data source behind a merged notice', () => {
  const calls: string[] = [];
  const retry = {
    sessions: (rootId: string) => calls.push('sessions:' + rootId),
    joinedRooms: (rootId: string) => calls.push('joinedRooms:' + rootId),
    search: () => calls.push('search'),
  };
  retryHostNotice('mac', { search: 'search failed' }, retry);
  assert.deepEqual(calls, ['sessions:mac', 'search']);

  calls.length = 0;
  retryHostNotice('mac', { joinedRooms: 'rooms failed', search: 'search failed' }, retry);
  assert.deepEqual(calls, ['sessions:mac', 'joinedRooms:mac', 'search']);

  calls.length = 0;
  retryHostNotice('mac', {}, retry);
  assert.deepEqual(calls, ['sessions:mac']);
});

test('room and search failures join one notice only for their own root', () => {
  const roomError = 'nsh/host: ios.hostQuery timed out after 30000 ms';
  const searchError = 'another query failure';
  assert.deepEqual(mergeHostSyncError({ kind: 'idle' }, roomError, searchError), {
    kind: 'failed',
    error: roomError,
  });
  assert.deepEqual(mergeHostSyncError({ kind: 'syncing' }, roomError), {
    kind: 'failed',
    error: roomError,
  });
  assert.deepEqual(mergeHostSyncError({ kind: 'idle' }), { kind: 'idle' });
});
