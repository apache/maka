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
import { recentMessages, updateMenuPreview } from '../app/screens/chats/chatPreview.ts';
import {
  previewCatalogGeneration,
  previewHostGeneration,
} from '../app/state/previewEligibility.ts';

test('chat previews require explicit non-incognito status and a current catalog', () => {
  const generation = (
    incognito: boolean | undefined,
    connected: number | undefined,
    catalog: number | undefined,
  ) => {
    const host = previewHostGeneration(incognito, connected);
    return host === undefined ? undefined : previewCatalogGeneration(host, catalog);
  };
  assert.equal(generation(false, undefined, undefined), undefined, 'offline');
  assert.equal(generation(false, undefined, 1), undefined, 'agent endpoint unavailable');
  assert.equal(generation(false, 1, undefined), undefined, 'catalog not received');
  assert.equal(generation(true, 1, 1), undefined);
  assert.equal(generation(undefined, 1, 1), undefined);
  assert.equal(generation(false, 1, 1), 1);
  assert.equal(generation(false, 2, 1), undefined, 'old catalog after reconnect');
  assert.equal(generation(false, 2, 2), 2);
});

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
      body('answer', {
        position: { kind: 'live', sequence: 1, fact: 'fact-1', itemIndex: 0 },
        order: { path: [1], itemIndex: 0 },
      }),
      body('continuation', {
        offset: 6,
        position: { kind: 'live', sequence: 1, fact: 'fact-1', itemIndex: 0 },
        order: { path: [1], itemIndex: 0 },
      }),
      body('automated', { role: 'user', origin: { kind: 'discovery_report', sessionId: 'other' } }),
    ],
  });
  assert.deepEqual(
    messages.map(({ sender, text }) => [sender, text]),
    [
      ['Maka', 'first'],
      ['You', 'second question'],
      ['Maka', 'answercontinuation'],
    ],
  );
});

test('room preview omits removed messages and empty attachment captions', () => {
  const page = {
    kind: 'room',
    page: {
      items: [
        { id: '1', author: { kind: 'human' }, content: { text: 'Hello', attachments: [] } },
        {
          id: '2',
          author: { kind: 'session', execution: { sessionId: 'a' } },
          content: { text: '   ', attachments: [] },
        },
        {
          id: '3',
          author: { kind: 'session', execution: { sessionId: 'a' } },
          content: { text: 'removed', attachments: [] },
          deletedAt: 1,
        },
      ],
    },
  } as AgentHistoryPage;
  assert.deepEqual(recentMessages(page), [{ id: '1', sender: 'You', text: 'Hello' }]);
});

test('preview strips mention links before truncation and preserves Unicode characters', () => {
  const text = `[@Alice](maka://session/${'x'.repeat(600)})   ${'😀'.repeat(512)}`;
  const page = {
    kind: 'ready',
    chunks: [{ role: 'user', field: 'body', offset: 0, text }],
  } as AgentHistoryPage;
  const [message] = recentMessages(page);
  assert.equal(message.text, `@Alice ${'😀'.repeat(505)}`);
});

test('preview includes attachment-only messages and names Room authors', () => {
  const page = {
    kind: 'room',
    page: {
      items: [
        {
          id: '1',
          author: { kind: 'human' },
          content: { text: '', attachments: [{ name: 'notes.pdf' }] },
        },
        {
          id: '2',
          author: { kind: 'session', execution: { sessionId: 'a' } },
          content: { text: 'hi', attachments: [] },
        },
        {
          id: '3',
          author: { kind: 'remote', rootId: 'remote', sessionId: 'b' },
          content: { text: '', attachments: [{ name: 'image.png' }] },
        },
      ],
    },
  } as AgentHistoryPage;
  const members = [{ sessionId: 'a', title: 'Alice' }] as Parameters<typeof recentMessages>[1];
  assert.deepEqual(recentMessages(page, members), [
    { id: '1', sender: 'You', text: 'notes.pdf' },
    { id: '2', sender: { name: 'Alice' }, text: 'hi' },
    { id: '3', sender: 'Agent', text: 'image.png' },
  ]);
  const chat = {
    kind: 'ready',
    chunks: [
      { role: 'user', field: 'body', offset: 0, text: '', attachments: [{ name: 'photo.jpg' }] },
    ],
  } as AgentHistoryPage;
  assert.deepEqual(recentMessages(chat), [{ id: '0', sender: 'You', text: 'photo.jpg' }]);
});

test('a tail-only continuation is visible but internal continuations stay filtered', () => {
  const page = {
    kind: 'ready',
    chunks: [
      { role: 'assistant', field: 'body', offset: 40, text: 'tail reply' },
      {
        role: 'user',
        field: 'body',
        offset: 40,
        text: 'automated tail',
        origin: { kind: 'discovery_report', sessionId: 'x' },
      },
      { role: 'assistant', field: 'body', offset: 40, text: 'citation tail', sourceCitation: true },
      { role: 'assistant', field: 'body', offset: 40, text: 'work tail', work: {} },
      { role: 'assistant', field: 'body', offset: 40, text: 'tool tail', tool: {} },
    ],
  } as AgentHistoryPage;
  assert.deepEqual(recentMessages(page), [{ id: '0', sender: 'Maka', text: 'tail reply' }]);
});

test('only visible menus refresh, with distinct snapshots across openings', () => {
  const hidden = { visible: false, revision: 0 };
  assert.deepEqual(updateMenuPreview(hidden, 'refresh'), hidden);
  const shown = updateMenuPreview(hidden, 'show');
  assert.deepEqual(shown, { visible: true, revision: 0 });
  const loaded = updateMenuPreview(shown, 'refresh');
  assert.deepEqual(loaded, { visible: true, revision: 1 });
  const closed = updateMenuPreview(loaded, 'hide');
  assert.deepEqual(closed, { visible: false, revision: 1 });
  assert.deepEqual(updateMenuPreview(closed, 'refresh'), closed);
  assert.deepEqual(updateMenuPreview(updateMenuPreview(closed, 'show'), 'refresh'), {
    visible: true,
    revision: 2,
  });
});
