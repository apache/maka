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
import { memoryChange, type MemoryRecord } from '../app/state/settings/memory.ts';

const original: MemoryRecord = {
  id: 'personal',
  content: 'Use Rust',
  source: 'user',
  pinned: false,
  createdAt: 1,
  updatedAt: 2,
  expiresAt: new Date(2032, 1, 29, 9, 30).getTime(),
};

test('pinning does not rewrite content or round an existing expiry to the end of the day', () => {
  assert.deepEqual(
    memoryChange(original, { content: original.content, pinned: true, expiry: '2032-02-29' }),
    { kind: 'update', id: original.id, pinned: true },
  );
});

test('clearing an expiry explicitly removes it without changing the pin', () => {
  assert.deepEqual(
    memoryChange(original, { content: original.content, pinned: false, expiry: '' }),
    {
      kind: 'update',
      id: original.id,
      clearExpiresAt: true,
    },
  );
});

test('new memories expire at local day end and reject normalized dates and empty text', () => {
  const draft = { content: ' Use Rust ', pinned: false, expiry: '2032-02-29' };
  assert.deepEqual(memoryChange(null, draft), {
    kind: 'create',
    content: 'Use Rust',
    pinned: false,
    expiresAt: new Date(2032, 1, 29, 23, 59, 59, 999).getTime(),
  });
  assert.equal(memoryChange(null, { ...draft, expiry: '2031-02-29' }), 'invalidDate');
  assert.equal(memoryChange(null, { ...draft, content: '  ' }), 'empty');
});
