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
import { consumeSentQuotes, findDraftQuote, saveQuoteComment } from '../app/state/draftQuotes.ts';
import { fileQuote } from '../app/state/fileQuotes.ts';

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
