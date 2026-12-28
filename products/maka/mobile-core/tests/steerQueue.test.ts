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
import type { AgentQueue } from '../app/bridge';
import type { ComposerSend } from '../app/state/chat';
import {
  copySteerIfCurrent,
  indexSteers as scopedSteers,
  pendingSendBubble,
} from '../app/state/steerQueue.ts';

const pending: AgentQueue = {
  revision: 10,
  entries: [
    { messageId: 'one', kind: 'steering', preview: 'same' },
    { messageId: 'two', kind: 'steering', origin: null, preview: 'same' },
    {
      messageId: 'auto',
      kind: 'steering',
      preview: 'same',
      origin: { kind: 'automation', automationId: 'a1', title: 'nightly' },
    },
    { messageId: 'next', kind: 'followup', preview: 'same' },
    { messageId: 'held', kind: 'held', preview: 'same' },
    { messageId: 'sent', kind: 'in_flight', preview: 'same' },
  ],
};

const indexSteers = (queue: AgentQueue | undefined, generation: number | undefined) =>
  scopedSteers(queue, generation, 'root', 'session-a', 1);

test('only currently pending user steers offer distinct actions even with identical previews', () => {
  const steers = indexSteers(pending, 7);
  assert.deepEqual([...steers.keys()], ['one', 'two']);
  assert.notEqual(steers.get('one')?.menuKey, steers.get('two')?.menuKey);
  assert.equal(indexSteers(undefined, 7).size, 0);
  assert.equal(indexSteers(pending, undefined).size, 0);
});

test('open steer menus expire on consumption, concurrent edits or reconnect', () => {
  const key = indexSteers(pending, 7).get('one')?.menuKey;
  assert.equal(indexSteers({ revision: 11, entries: [] }, 7).get('one'), undefined);
  assert.notEqual(indexSteers({ ...pending, revision: 11 }, 7).get('one')?.menuKey, key);
  assert.notEqual(indexSteers(pending, 8).get('one')?.menuKey, key);
});

test('reopening a local steer after a remote edit shows the version the menu can change', () => {
  const send: ComposerSend = {
    id: 1,
    generation: 7,
    historyThrough: 0,
    state: 'queued',
    startsRun: false,
    delivery: 'steer',
    messageId: 'one',
    revision: 3,
    draft: { input: { text: 'A' }, quotes: [], links: [], attachments: [] },
  };
  const bubble = (revision: number, preview: string) =>
    pendingSendBubble(
      send,
      indexSteers({ revision, entries: [{ messageId: 'one', kind: 'steering', preview }] }, 7),
    );
  const before = bubble(3, 'A');
  const after = bubble(4, 'B');
  assert.equal(before.preview, 'A');
  assert.equal(after.preview, 'B');
  assert.ok(before.menuKey);
  assert.ok(after.menuKey);
  assert.notEqual(after.menuKey, before.menuKey);
});

test('copy uses the complete body for the bound steer, not its display preview', async () => {
  const body = `${'long message '.repeat(12)}\nsecond line`;
  const key = indexSteers(pending, 7).get('one')!.menuKey;
  const copied: string[] = [];
  await copySteerIfCurrent(
    key,
    () => key,
    async () => ({ message: body }),
    (text) => copied.push(text),
  );
  assert.deepEqual(copied, [body]);
});

test('old menus, consumed steers and delayed reads cannot copy another message', async () => {
  const key = indexSteers(pending, 7).get('one')!.menuKey;
  let currentKey: string | undefined = key;
  const copied: string[] = [];
  let reads = 0;
  const read = async () => {
    reads++;
    return { message: 'wrong' };
  };
  const copy = (text: string) => copied.push(text);
  const revised = indexSteers({ ...pending, revision: 11 }, 7).get('one')!.menuKey;
  const reconnected = indexSteers(pending, 8).get('one')!.menuKey;
  const otherSession = scopedSteers(pending, 7, 'root', 'session-b', 1).get('one')!.menuKey;
  const returned = scopedSteers(pending, 7, 'root', 'session-a', 2).get('one')!.menuKey;
  const otherRoot = scopedSteers(pending, 7, 'other-root', 'session-a', 1).get('one')!.menuKey;
  const otherMessage = indexSteers(pending, 7).get('two')!.menuKey;
  for (const stale of [otherRoot, otherSession, otherMessage, revised, reconnected, returned]) {
    currentKey = stale;
    await copySteerIfCurrent(key, () => currentKey, read, copy);
  }
  assert.equal(reads, 0);
  currentKey = key;
  await copySteerIfCurrent(
    key,
    () => currentKey,
    async () => null,
    copy,
  );
  for (const changed of [
    undefined,
    revised,
    reconnected,
    returned,
    otherSession,
    otherRoot,
    otherMessage,
  ]) {
    currentKey = key;
    let resolve!: (result: { message: string }) => void;
    const pendingRead = copySteerIfCurrent(
      key,
      () => currentKey,
      () =>
        new Promise((done) => {
          resolve = done;
        }),
      copy,
    );
    currentKey = changed;
    resolve({ message: 'late' });
    await pendingRead;
  }
  assert.deepEqual(copied, []);
  currentKey = returned;
  await copySteerIfCurrent(
    returned,
    () => currentKey,
    async () => ({ message: 'after return' }),
    copy,
  );
  assert.deepEqual(copied, ['after return']);
});
