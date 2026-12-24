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
import { prepareForward } from '../../../../plugins/agent/conversations/ui/forwardMessages.ts';
import { appendDistinctDraftQuotes } from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import { quoteFromSession } from '../app/sideQuestionAnchors.ts';

const source = {
  sessionId: 'A',
  sessionName: 'Design',
  through: 21,
  capturedAt: 1234,
  user: 'You',
  assistant: 'Assistant',
};
function item(id, text, extra = {}) {
  return {
    kind: 'row',
    rowId: id,
    row: {
      messageId: id,
      turnId: 'turn',
      role: 'user',
      field: 'body',
      position: { kind: 'live', sequence: 3, fact: id, itemIndex: 0 },
      totalBytes: Buffer.byteLength(text),
      attachments: [],
      hasReferences: false,
      prefix: true,
      text,
      ...extra,
    },
  };
}
const current = () => true;

test('a partial history window reads the selected body at its own fence, preserving roles and provenance', async () => {
  const body = '头部\n\n**方案** 🧩';
  const a = item('a', body, { text: '头部', metadataThrough: 15 });
  const b = item('b', body, { role: 'assistant', finalOutput: true });
  const result = await prepareForward(
    [a, b],
    2,
    source,
    async (original) => {
      assert.equal(original.sessionId, 'A');
      assert.equal(original.through, 15);
      assert.deepEqual(original.position, a.row.position);
      assert.equal(original.totalBytes, Buffer.byteLength(body));
      return body;
    },
    current,
  );
  assert.equal(result.kind, 'ready');
  const quotes = result.quotes;
  assert.deepEqual(
    quotes.map((q) => [q.sourceMessageId, q.label]),
    [
      ['a', '1. You · Design'],
      ['b', '2. Assistant · Design'],
    ],
  );
  for (const q of quotes) {
    assert.equal(q.text, body);
    assert.equal(q.sourceTurnId, 'turn');
    assert.deepEqual(q.source, {
      sessionId: 'A',
      sessionName: 'Design',
      capturedAt: 1234,
      truncated: false,
    });
    assert.equal(quoteFromSession(q, 'B'), false);
  }
  const prior = [{ text: 'prior', note: 'keep' }];
  assert.deepEqual(appendDistinctDraftQuotes(prior, quotes, []), [...prior, ...quotes]);
});

test('ineligible or vanished rows reject the batch before any source read', async () => {
  const a = item('a', 'longer', { text: 'long' });
  for (const invalid of [
    { kind: 'bot' },
    item('b', ''),
    item('b', 'reply', { role: 'assistant', finalOutput: false }),
    item('b', 'photo', { attachments: [{ id: 'photo' }] }),
    item('b', 'quote', { hasReferences: true }),
    item('b', 'unloaded metadata', { hasReferences: undefined, attachments: undefined }),
    item('b', 'scheduled', { origin: { kind: 'automation' } }),
    item('b', 'draft', { position: undefined }),
    item('b', 'tool', { field: 'arguments' }),
  ]) {
    assert.equal(
      (await prepareForward([a, invalid], 2, source, assert.fail, current)).kind,
      'failed',
    );
  }
  assert.equal((await prepareForward([a], 2, source, assert.fail, current)).kind, 'failed');
  assert.equal(
    (await prepareForward(Array(17).fill(a), 17, source, assert.fail, current)).kind,
    'failed',
  );
});

test('the whole selection shares a UTF-8 byte budget, including unloaded tails', async () => {
  const exact = item('a', '🧩'.repeat(16384));
  assert.equal((await prepareForward([exact], 1, source, assert.fail, current)).kind, 'ready');
  const next = item('b', 'b', { prefix: false });
  assert.equal(
    (await prepareForward([next, exact], 2, source, assert.fail, current)).kind,
    'failed',
  );
});

test('cancelling while reading cannot expose a partial batch or continue with later rows', async () => {
  let active = true;
  const rows = ['a', 'b', 'c'].map((id) => item(id, id, { prefix: false }));
  const result = await prepareForward(
    rows,
    3,
    source,
    async (original) => {
      assert.equal(original.key, 'a');
      active = false;
      return 'a';
    },
    () => active,
  );
  assert.deepEqual(result, { kind: 'cancelled' });
});
