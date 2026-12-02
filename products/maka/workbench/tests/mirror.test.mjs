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
  formatCompactTime,
  mirrorPage,
  parseServerInviteLink,
  snippetRuns,
} from '../../../../plugins/shared/makaServer.ts';

test('mirror pagination restarts once from the head when the server reports a snapshot change', async () => {
  const request = {
    kind: 'transcript',
    rootId: 'offline',
    sessionId: 'chat',
    cursor: { revision: 'old', sequence: 2 },
  };
  const calls = [];
  const fresh = {
    kind: 'ready',
    value: {
      rootId: 'offline',
      sessionId: 'chat',
      kind: 'agent',
      title: 'Offline',
      projectId: null,
      lastSyncedAtMs: 1,
      messages: [{ messageId: 'm1', role: 'assistant', bodyText: 'Updated head' }],
      nextCursor: { revision: 'new', sequence: 1 },
    },
  };
  const result = await mirrorPage(async (input) => {
    calls.push(input);
    return input.cursor ? { kind: 'changed' } : fresh;
  }, request);
  assert.deepEqual(calls, [request, { ...request, cursor: undefined }]);
  assert.deepEqual(result, { restarted: true, reply: fresh });
});

test('an oversized message reports the page limit without re-fetching its cursor', async () => {
  const request = {
    kind: 'transcript',
    rootId: 'offline',
    sessionId: 'room',
    cursor: { revision: 'current', sequence: 4 },
  };
  const calls = [];
  const result = await mirrorPage(async (input) => {
    calls.push(input);
    return { kind: 'too_large' };
  }, request);
  assert.deepEqual(calls, [request]);
  assert.deepEqual(result, { restarted: false, reply: { kind: 'too_large' } });
});

test('an invitation decodes server origin, token, optional pin, and ignores unknown future params', () => {
  assert.deepEqual(
    parseServerInviteLink(
      ` maka://server/v1?url=https%3A%2F%2Fwork.example%3A8443%2F&invite=a%2Bb%26c&pin=${'a1'.repeat(32)}&name=Office `,
    ),
    { serverUrl: 'https://work.example:8443/', inviteToken: 'a+b&c', certSha256: 'a1'.repeat(32) },
  );
  assert.deepEqual(
    parseServerInviteLink('maka://server/v1?invite=fixture&url=http%3A%2F%2Flocalhost%3A3000'),
    { serverUrl: 'http://localhost:3000', inviteToken: 'fixture' },
  );
});

test('an invitation refuses wrong schemes or missing required fields', () => {
  for (const raw of [
    'not a link',
    'maka://server/v2?url=https%3A%2F%2Fwork.example&invite=fixture',
    'maka://server/v1?invite=fixture',
    'maka://server/v1?url=https%3A%2F%2Fwork.example',
    'maka://server/v1?url=https%3A%2F%2Fwork.example&invite=%20',
  ]) {
    assert.throws(() => parseServerInviteLink(raw), Error);
  }
});

test('snippetRuns strips FTS brackets and marks highlighted segments', () => {
  assert.deepEqual(snippetRuns('hello [world] and [maka]!'), [
    { text: 'hello ', matched: false },
    { text: 'world', matched: true },
    { text: ' and ', matched: false },
    { text: 'maka', matched: true },
    { text: '!', matched: false },
  ]);
  assert.deepEqual(snippetRuns('plain snippet'), [{ text: 'plain snippet', matched: false }]);
});

test('formatCompactTime omits the date on the same day and includes month/day across days', () => {
  const now = new Date(2026, 11, 2, 17, 5).getTime();
  const earlierToday = new Date(2026, 11, 2, 16, 28).getTime();
  const yesterday = new Date(2026, 11, 1, 16, 28).getTime();
  const todayText = formatCompactTime(earlierToday, now);
  const yesterdayText = formatCompactTime(yesterday, now);
  assert.ok(todayText.includes('28'));
  assert.ok(yesterdayText.length > todayText.length);
});
