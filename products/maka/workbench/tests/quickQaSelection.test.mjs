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
  createQuickQaSelectionBridge,
  formatQuickQaPrompt,
  getQuickQaSelectionBridge,
  GLOBAL_QUICK_QA_SELECTION_KEY,
  MAX_QUICK_QA_QUOTE_CHARS,
  normalizeQuickQaQuote,
  previewQuickQaQuote,
  quickQaSelection,
} from '../app/quickQaSelection.ts';

test('normalizeQuickQaQuote rejects empty or whitespace-only text and normalizes line endings', () => {
  assert.equal(normalizeQuickQaQuote(''), null);
  assert.equal(normalizeQuickQaQuote('   \t\r\n  '), null);
  assert.deepEqual(normalizeQuickQaQuote('  line 1\r\nline 2\rline 3  '), {
    text: 'line 1\nline 2\nline 3',
    truncated: false,
    originalLength: 20,
  });
});

test('normalizeQuickQaQuote trims long text by Unicode code points without splitting surrogate pairs', () => {
  const emojis = '🚀'.repeat(MAX_QUICK_QA_QUOTE_CHARS + 5);
  const clipped = normalizeQuickQaQuote(emojis);
  assert.ok(clipped);
  assert.equal(clipped.truncated, true);
  assert.equal(clipped.originalLength, MAX_QUICK_QA_QUOTE_CHARS + 5);
  assert.equal(Array.from(clipped.text).length, MAX_QUICK_QA_QUOTE_CHARS);
  assert.equal(clipped.text, '🚀'.repeat(MAX_QUICK_QA_QUOTE_CHARS));

  const custom = normalizeQuickQaQuote('abcdef   xyz', 8);
  assert.deepEqual(custom, {
    text: 'abcdef',
    truncated: true,
    originalLength: 12,
  });

  // Non-finite maxChars falls back safely to default cap instead of producing an empty quote.
  for (const invalid of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    const res = normalizeQuickQaQuote('hello world', invalid);
    assert.deepEqual(res, { text: 'hello world', truncated: false, originalLength: 11 });
    assert.equal(previewQuickQaQuote('hello world', invalid), 'hello world');
  }
  assert.deepEqual(normalizeQuickQaQuote('abc', 0), {
    text: 'a',
    truncated: true,
    originalLength: 3,
  });
  assert.equal(previewQuickQaQuote('abc', -5), 'a…');
});

test('previewQuickQaQuote collapses whitespace and truncates cleanly', () => {
  assert.equal(previewQuickQaQuote('   \n\t  '), '');
  assert.equal(previewQuickQaQuote('hello\n\n  world\t!'), 'hello world !');
  assert.equal(previewQuickQaQuote({ text: 'alpha beta gamma' }, 10), 'alpha beta…');
  assert.equal(previewQuickQaQuote('😀😁😂😃😄', 3), '😀😁😂…');
});

test('formatQuickQaPrompt assembles quoted context and question cleanly', () => {
  assert.equal(formatQuickQaPrompt('  What is this?  ', null), 'What is this?');
  assert.equal(
    formatQuickQaPrompt('Explain', { text: 'first\n\nsecond', truncated: false }),
    'Quoted context:\n> first\n>\n> second\n\nQuestion:\nExplain',
  );
  assert.equal(
    formatQuickQaPrompt('Summarize', { text: 'very long text', truncated: true }),
    'Quoted context:\n> very long text\n\n[Excerpt truncated]\n\nQuestion:\nSummarize',
  );
  assert.equal(
    formatQuickQaPrompt('   ', { text: 'only context', truncated: false }),
    'Quoted context:\n> only context',
  );
});

test('createQuickQaSelectionBridge tracks availability, ignores stale unregister, and passes normalized quotes', () => {
  const bridge = createQuickQaSelectionBridge();
  const events = [];
  const unsubscribe = bridge.subscribe(() => events.push(bridge.isAvailable()));

  assert.equal(bridge.isAvailable(), false);
  assert.equal(bridge.open('hello'), false);

  const received = [];
  const unregisterFirst = bridge.register({
    open(quote) {
      received.push(['first', quote]);
      return true;
    },
  });
  assert.equal(bridge.isAvailable(), true);
  assert.deepEqual(events, [true]);

  assert.equal(bridge.open('   \n\t '), false);
  assert.equal(received.length, 0);

  assert.equal(bridge.open('  selected passage  '), true);
  assert.deepEqual(received, [
    ['first', { text: 'selected passage', truncated: false, originalLength: 16 }],
  ]);

  // Replacing with a second handler keeps availability true; calling the first unregister must not clear it.
  const unregisterSecond = bridge.register({
    open(quote) {
      received.push(['second', quote]);
      return true;
    },
  });
  unregisterFirst();
  assert.equal(bridge.isAvailable(), true);
  assert.equal(bridge.open('second selection'), true);
  assert.equal(received[1][0], 'second');
  assert.equal(received[1][1].text, 'second selection');

  unregisterSecond();
  assert.equal(bridge.isAvailable(), false);
  assert.equal(bridge.open('after unregister'), false);
  unsubscribe();
});

test('globalThis singleton shares state across independent bundle imports', () => {
  const previous = globalThis[GLOBAL_QUICK_QA_SELECTION_KEY];
  delete globalThis[GLOBAL_QUICK_QA_SELECTION_KEY];
  try {
    const a = getQuickQaSelectionBridge();
    const b = getQuickQaSelectionBridge();
    assert.equal(a, b);
    assert.equal(globalThis[GLOBAL_QUICK_QA_SELECTION_KEY], a);

    const seen = [];
    const unregister = quickQaSelection.register({
      open(quote) {
        seen.push(quote.text);
        return true;
      },
    });
    assert.equal(a.isAvailable(), true);
    assert.equal(b.open('cross-bundle text'), true);
    assert.deepEqual(seen, ['cross-bundle text']);
    unregister();
    assert.equal(quickQaSelection.isAvailable(), false);
  } finally {
    if (previous === undefined) delete globalThis[GLOBAL_QUICK_QA_SELECTION_KEY];
    else globalThis[GLOBAL_QUICK_QA_SELECTION_KEY] = previous;
  }
});
