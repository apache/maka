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
import {
  appendDistinctDraftQuotes,
  draftQuoteLimit,
  reloadedDraftQuotes,
  restoredDraftQuotes,
  updateDraftQuoteNote,
  upsertDraftQuote,
} from '../../../../plugins/agent/conversations/ui/sendReceipt.ts';
import { quoteFromSession } from '../app/sideQuestionAnchors.ts';

const source = {
  sessionId: 'A',
  sessionName: 'Design',
  through: 21,
  capturedAt: 1234,
  user: 'You',
  assistant: 'Assistant',
  countLabel: '2 messages',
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
  const { quote } = result;
  const { items, source: provenance } = quote.transcript;
  assert.deepEqual(
    items.map((m) => m.sourceMessageId),
    ['a', 'b'],
  );
  assert.equal(quote.label, 'Design · 2 messages');
  assert.equal(quote.text, `You · ${body}\nAssistant · ${body}`);
  assert.deepEqual(
    items.map((m) => [m.role, m.through, m.position]),
    [
      ['user', 15, a.row.position],
      ['assistant', 21, b.row.position],
    ],
  );
  for (const q of items) {
    assert.equal(q.text, body);
    assert.equal(q.sourceTurnId, 'turn');
  }
  assert.deepEqual(provenance, {
    sessionId: 'A',
    sessionName: 'Design',
    capturedAt: 1234,
    truncated: false,
  });
  assert.equal(quoteFromSession(quote, 'B'), false);
  const prior = [{ text: 'prior', note: 'keep' }];
  assert.deepEqual(appendDistinctDraftQuotes(prior, [quote], []), [...prior, quote]);
});

test('ineligible or vanished rows reject the batch before any source read', async () => {
  const a = item('a', 'longer', { text: 'long' });
  for (const invalid of [
    { kind: 'baka' },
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

test('the whole selection fits in 64 KiB by previewing only the largest bodies at UTF-8 boundaries', async () => {
  const exact = item('a', '🧩'.repeat(16384));
  const full = await prepareForward([exact], 1, source, assert.fail, current);
  assert.equal(full.quote.transcript.items[0].text, exact.row.text);
  assert.equal(draftQuoteLimit([full.quote]), null);
  assert.equal(draftQuoteLimit([{ ...full.quote, label: '文'.repeat(22000) }]), 'oversize');
  const next = item('b', 'b');
  const limited = await prepareForward([next, exact], 2, source, assert.fail, current);
  assert.equal(limited.kind, 'ready');
  const [short, long] = limited.quote.transcript.items;
  assert.equal(short.text, 'b');
  assert.equal(long.text, '🧩'.repeat(256));
  assert.equal(long.totalBytes, 65536);
  assert.equal(limited.quote.transcript.source.truncated, true);
  assert.equal(limited.quote.text, 'You · b\nYou · ' + '🧩'.repeat(24) + '…');
  assert.equal(draftQuoteLimit([full.quote, limited.quote]), 'oversize');
  const partial = item('c', '文'.repeat(30000), { prefix: false, text: 'tail' });
  const result = await prepareForward(
    [partial],
    1,
    source,
    async (original, preview) => {
      assert(preview);
      assert.equal(original.totalBytes, 90000);
      return '文'.repeat(400);
    },
    current,
  );
  assert.equal(result.quote.transcript.items[0].text, '文'.repeat(341));
});

test('a retry preserves a newer card comment while a new forward has its own identity and limits', async () => {
  const rows = [item('a', 'A'), item('b', 'B')];
  const make = async () => (await prepareForward(rows, 2, source, assert.fail, current)).quote;
  const first = await make(),
    second = await make();
  assert.notEqual(first.transcript.id, second.transcript.id);
  assert.deepEqual(upsertDraftQuote([first], second, []).quotes, [first, second]);
  const edited = updateDraftQuoteNote([first], 0, 'keep my edit', []);
  assert.deepEqual(restoredDraftQuotes(edited, [first, second]), [...edited, second]);
  const prior = Array.from({ length: 15 }, (_, i) => ({ text: String(i) }));
  assert.equal(appendDistinctDraftQuotes(prior, [first], []).length, 16);
  assert.equal(appendDistinctDraftQuotes(prior, [first], [second]), null);
  const cards = await Promise.all(Array.from({ length: 8 }, make));
  assert.equal(draftQuoteLimit(cards), null);
  assert.equal(appendDistinctDraftQuotes(cards, [first], []), null);
});

test('draft reload keeps saved forwards when concurrent quote edits exceed either limit', async () => {
  const card = async (id, text) =>
    (await prepareForward([item(id, text)], 1, source, assert.fail, current)).quote;
  const incoming = await card('new', 'B');
  const old = await card('old', 'A');
  const saved = [old, incoming];
  const local = { text: 'added while reloading' };
  assert.deepEqual(reloadedDraftQuotes([old], [local], saved), {
    quotes: [local, incoming],
    limit: null,
  });
  assert.deepEqual(reloadedDraftQuotes([old], [local, incoming], saved), {
    quotes: [local, incoming],
    limit: null,
  });
  const full = Array.from({ length: 16 }, (_, i) => ({ text: String(i) }));
  assert.deepEqual(reloadedDraftQuotes([], full, [incoming]), {
    quotes: [incoming],
    limit: 'full',
  });
  const large = await card('large', 'a'.repeat(65536));
  assert.deepEqual(reloadedDraftQuotes([], [large], [incoming]), {
    quotes: [incoming],
    limit: 'oversize',
  });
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
