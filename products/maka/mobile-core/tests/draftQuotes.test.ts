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
import {
  consumeSentQuotes,
  findDraftQuote,
  mergePendingQuotes,
  saveQuoteComment,
  updateQuoteNote,
} from '../app/state/draftQuotes.ts';
import { fileQuote } from '../app/draftQuotes.ts';

const message = {
  id: 1,
  sourceKey: 'message:1',
  reference: { text: 'original text', label: 'Maka', sourceMessageId: 'm1', sourceTurnId: 't1' },
};
const diff = { id: 2, ...fileQuote('src/a.ts', '2-3', { side: 'new', text: '  first\n  second' }) };

test('comments retain original text and source, reopen with the existing note, and can be cleared', () => {
  const first = saveQuoteComment([], message, 'first note', 16)!;
  const both = saveQuoteComment(first, diff, 'diff note', 16)!;
  assert.equal(findDraftQuote(both, message)?.reference.note, 'first note');
  const changed = saveQuoteComment(both, message, 'edited note', 16)!;
  assert.deepEqual(
    changed.map((q) => q.reference),
    [
      { ...message.reference, note: 'edited note' },
      { ...diff.reference, note: 'diff note' },
    ],
  );
  const cleared = saveQuoteComment(changed, message, '   ', 16)!;
  assert.deepEqual(cleared[0].reference, message.reference);
  assert.equal(cleared[1], changed[1]);
});

test('an old receipt cannot consume an edit, including when it arrives before the editor saves', () => {
  const sent = saveQuoteComment([], message, 'sent', 16)!;
  const edited = saveQuoteComment(sent, message, 'edited while sending', 16)!;
  assert.deepEqual(consumeSentQuotes(edited, sent), edited);
  const afterReceipt = consumeSentQuotes(sent, sent);
  const savedAfterReceipt = saveQuoteComment(
    afterReceipt,
    { ...message, id: 3 },
    'saved after receipt',
    16,
  )!;
  assert.deepEqual(savedAfterReceipt[0].reference, {
    ...message.reference,
    note: 'saved after receipt',
  });
  assert.deepEqual(consumeSentQuotes(savedAfterReceipt, sent), savedAfterReceipt);
  assert.equal(saveQuoteComment(savedAfterReceipt, diff, 'over limit', 1), undefined);
});

test('editing a failed send recovers missing notes without replacing the draft quote', () => {
  const failed = saveQuoteComment([], { ...message, id: 3 }, 'A', 16)!;
  const restored = mergePendingQuotes([message], [...failed, diff])!;
  assert.deepEqual(restored, [
    { ...message, reference: { ...message.reference, note: 'A' } },
    diff,
  ]);
  assert.deepEqual(mergePendingQuotes(restored, failed), restored);
  assert.deepEqual(mergePendingQuotes(restored, [message]), restored);
});

test('conflicting notes reject the whole failed edit without changing either draft', () => {
  const current = saveQuoteComment([diff], message, 'B', 16)!;
  const pending = saveQuoteComment(saveQuoteComment([], diff, 'recover', 16)!, message, 'A', 16)!;
  const before = structuredClone({ current, pending });
  assert.equal(mergePendingQuotes(current, pending), undefined);
  assert.deepEqual({ current, pending }, before);
});

test('blank comments follow the host Unicode whitespace rules on add and edit', () => {
  const blank = saveQuoteComment([], message, '\u0085', 16)!;
  assert.equal(blank[0].reference.note, undefined);
  const edited = saveQuoteComment(blank, message, '\uFEFF', 16)!;
  assert.equal(edited[0].reference.note, '\uFEFF');
  assert.equal(saveQuoteComment(edited, message, '\u0085', 16)![0].reference.note, undefined);
});

test('editing an earlier comment targets its draft id even with identical excerpts', () => {
  const repeated = [1, 2, 3].map((id) => ({
    ...message,
    id,
    reference: { ...message.reference, note: String(id) },
  }));
  const edited = updateQuoteNote(repeated, 2, '第二条\n补充');
  assert.deepEqual(edited, [
    repeated[0],
    { ...repeated[1], reference: { ...message.reference, note: '第二条\n补充' } },
    repeated[2],
  ]);
  assert.equal(edited[0], repeated[0]);
  assert.equal(edited[2], repeated[2]);
  assert.deepEqual(updateQuoteNote(edited, 4, 'stale'), edited);
  assert.deepEqual(consumeSentQuotes(edited, repeated), [edited[1]]);
});
