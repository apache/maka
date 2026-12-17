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
import type { AgentHistoryChunk, AgentHistoryPage } from '../app/bridge';
import { recentMessages } from '../app/screens/chats/chatPreview.ts';

test('chat preview shows only recent conversation text in reading order', () => {
  const body = (text: string, fields: Partial<AgentHistoryChunk> = {}) =>
    ({ role: 'assistant', field: 'body', offset: 0, text, ...fields }) as AgentHistoryChunk;
  const messages = recentMessages({
    kind: 'ready',
    through: 10,
    before: null,
    after: null,
    chunks: [
      body('older'),
      body('first'),
      body('second\n question', { role: 'user' }),
      body('internal', { field: 'thinking' }),
      body('result', { role: 'tool_result' }),
      body('reference', { sourceCitation: true }),
      body('answer'),
      body('continuation', { offset: 6 }),
      body('automated', { role: 'user', origin: { kind: 'discovery_report', sessionId: 'other' } }),
    ],
  });
  assert.deepEqual(
    messages.map(({ sender, text }) => [sender, text]),
    [
      ['Assistant', 'first'],
      ['You', 'second question'],
      ['Assistant', 'answer'],
    ],
  );
});

test('room preview omits removed messages and empty attachment captions', () => {
  const page = {
    kind: 'room',
    page: {
      items: [
        { id: '1', author: { kind: 'human' }, content: { text: 'Hello' } },
        { id: '2', author: { kind: 'session' }, content: { text: '   ' } },
        { id: '3', author: { kind: 'session' }, content: { text: 'removed' }, deletedAt: 1 },
      ],
    },
  } as AgentHistoryPage;
  assert.deepEqual(recentMessages(page), [{ id: '1', sender: 'You', text: 'Hello' }]);
});
