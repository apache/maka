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
import { createRootWrites } from '../app/rootWrites.ts';

test('a reopened Workbench restores the original Root, operation ID and input before retrying', async () => {
  for (const [method, input, value] of [
    [
      'send',
      { sessionId: 'chat', message: 'Run this once' },
      { kind: 'accepted', sessionId: 'chat' },
    ],
    [
      'respond',
      { sessionId: 'chat', requestId: 'approval', answer: { decision: 'allow' } },
      { kind: 'recorded' },
    ],
    [
      'create',
      { workspace: { kind: 'directory', path: '/original' } },
      { kind: 'created', session: { id: 'new' } },
    ],
  ]) {
    const commits = [];
    const calls = [];
    const dispatch = async (request) => {
      calls.push(structuredClone(request));
      if (
        !commits.some(
          ({ rootId, operationId }) =>
            rootId === request.rootId && operationId === request.operationId,
        )
      ) {
        commits.push(request);
        if (request.rootId === 'a' && commits.length === 1) throw new Error('the reply was lost');
      }
      return { kind: 'returned', value };
    };
    const original = createRootWrites(method, dispatch, () => {});
    await assert.rejects(original.start('a', 'shared-slot', input), /reply was lost/);

    const writes = createRootWrites(method, dispatch, () => {});
    writes.restore([{ scope: 'shared-slot', write: calls[0] }]);
    // An operation in the same slot on another machine is independent.
    assert.deepEqual(await writes.start('b', 'shared-slot', input), value);
    assert.throws(
      () => writes.start('a', 'shared-slot', { ...input, conflicting: true }),
      /awaiting confirmation/,
    );
    assert.deepEqual(await writes.retry('a', 'shared-slot'), value);
    assert.deepEqual(calls[2], calls[0]);
    assert.notEqual(calls[1].operationId, calls[0].operationId);
    assert.deepEqual(
      commits.map(({ rootId }) => rootId),
      ['a', 'b'],
    );
    assert.throws(() => writes.retry('a', 'shared-slot'), /No operation/);
  }
});

test('multiple journal entries in one conversation block a new send until each is confirmed', async () => {
  const calls = [];
  const writes = createRootWrites(
    'send',
    async ({ operationId }) => {
      calls.push(operationId);
      return { kind: 'returned', value: { sessionId: 'chat', kind: 'accepted' } };
    },
    () => {},
  );
  const entry = (operationId) => ({
    scope: 'chat',
    write: { rootId: 'remote', operationId, method: 'send', input: { sessionId: 'chat' } },
  });
  writes.restore([entry('older'), entry('newer')]);
  writes.restore([entry('older'), entry('newer')]);

  assert.deepEqual(
    writes.all().map(({ operationId }) => operationId),
    ['older'],
  );
  await writes.retry('remote', 'chat');
  assert.throws(() => writes.start('remote', 'chat', {}), /awaiting confirmation/);
  await writes.retry('remote', 'chat');
  assert.deepEqual(calls, ['older', 'newer']);
  assert.deepEqual(writes.all(), []);
});
