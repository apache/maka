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
import { recentBakaReply } from '../app/messageExportSelectionCore.ts';
import { recentReplyTarget } from '../app/history.ts';

test('recent reply ordinals count distinct copyable bodies across reverse pages', () => {
  const reply = (sequence, extra = {}) => ({
    position: { kind: 'live', sequence, fact: 'fact', itemIndex: 0 },
    role: 'assistant',
    field: 'body',
    totalBytes: 10,
    finalOutput: true,
    ...extra,
  });
  const imported = reply(1, {
    position: { kind: 'imported', path: [], snapshot: 's', messageOrdinal: 1, partOrdinal: 0 },
    finalOutput: false,
  });
  const chunks = [
    imported,
    reply(2),
    reply(3, { offset: 0 }),
    reply(3, { offset: 5 }),
    reply(4, { role: 'user' }),
    reply(5, { sourceCitation: true }),
    reply(6, { field: 'thinking' }),
    reply(7, { tool: {} }),
    reply(8, { finalOutput: false }),
    reply(9, { totalBytes: 0 }),
  ];
  for (let cut = 0; cut <= chunks.length; cut++) {
    for (const [ordinal, expected] of [
      [1, reply(3).position],
      [2, reply(2).position],
      [3, imported.position],
      [4, null],
    ]) {
      const select = recentReplyTarget(ordinal);
      assert.deepEqual(select(chunks.slice(cut)) ?? select(chunks.slice(0, cut)), expected);
    }
  }
});

test('Baka reply ordinals count visible text and choice prompts across outbox pages', () => {
  const first = { text: 'first' };
  const prompt = { text: '', choices: { options: [{ label: 'Run' }] } };
  const last = { text: 'last' };
  const messages = [first, { text: '   ' }, prompt, last, { text: '', attachments: [{}] }];
  for (let cut = 0; cut <= messages.length; cut++) {
    for (const [ordinal, expected] of [
      [1, last],
      [2, prompt],
      [3, first],
      [4, null],
    ]) {
      const select = recentBakaReply(ordinal);
      assert.equal(select(messages.slice(cut)) ?? select(messages.slice(0, cut)), expected);
    }
  }
});
