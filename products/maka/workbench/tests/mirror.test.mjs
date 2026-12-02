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
import { mirrorPage } from '../../../../plugins/shared/makaServer.ts';

test('a changed transcript restarts at the head and replaces its old cursor', async () => {
  const request = {
    kind: 'transcript',
    rootId: 'offline',
    sessionId: 'room',
    cursor: { revision: 'old', sequence: 42 },
  };
  const calls = [];
  const fresh = {
    kind: 'ready',
    value: {
      messages: [{ bodyText: 'Updated head' }],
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
