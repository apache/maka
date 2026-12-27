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
import { indexSteers, pendingSendBubble } from '../app/state/steerQueue.ts';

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
