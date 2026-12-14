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
  MAX_QUICK_QA_IMPORT_BYTES,
  MAX_QUICK_QA_QUOTE_BYTES,
  normalizeQuickQaQuote,
  previewQuickQaQuote,
  quickQaSelection,
  utf8ByteLength,
} from '../app/quickQaSelection.ts';

test('normalizeQuickQaQuote rejects empty or whitespace-only text and normalizes line endings', () => {
  assert.equal(normalizeQuickQaQuote(''), null);
  assert.equal(normalizeQuickQaQuote('   \t\r\n  '), null);
  assert.deepEqual(normalizeQuickQaQuote('  line 1\r\nline 2\rline 3  '), {
    text: 'line 1\nline 2\nline 3',
    truncated: false,
  });
});

test('normalizeQuickQaQuote enforces plain-text 8,000-byte UTF-8 budget without blockquote overhead or split code points', () => {
  // 1,200 short lines = 5,999 plain bytes (would exceed 8,000 if "> " were deducted per line).
  const manyShortLines = Array.from({ length: 1200 }, () => 'abcd').join('\n');
  assert.equal(utf8ByteLength(manyShortLines), 5999);
  assert.deepEqual(normalizeQuickQaQuote(manyShortLines), {
    text: manyShortLines,
    truncated: false,
  });

  // Exactly 8,000 plain ASCII bytes must be preserved intact without premature truncation.
  const exactAscii = 'a'.repeat(MAX_QUICK_QA_QUOTE_BYTES);
  assert.deepEqual(normalizeQuickQaQuote(exactAscii), {
    text: exactAscii,
    truncated: false,
  });

  // 8,001 plain ASCII bytes truncates to 7,997 + 3-byte ellipsis = 8,000 bytes.
  const overAscii = 'a'.repeat(MAX_QUICK_QA_QUOTE_BYTES + 1);
  const clippedAscii = normalizeQuickQaQuote(overAscii);
  assert.ok(clippedAscii);
  assert.equal(clippedAscii.truncated, true);
  assert.equal(utf8ByteLength(`${clippedAscii.text}…`), MAX_QUICK_QA_QUOTE_BYTES);

  const emojis = '🚀'.repeat(3000);
  const clippedEmoji = normalizeQuickQaQuote(emojis);
  assert.ok(clippedEmoji);
  assert.equal(clippedEmoji.truncated, true);
  assert.ok(
    utf8ByteLength(`${clippedEmoji.text}…`) <= MAX_QUICK_QA_QUOTE_BYTES,
    'truncated 4-byte emoji text plus ellipsis must fit within 8,000 UTF-8 bytes',
  );
  // Ensure no unpaired UTF-16 surrogates remain after truncation.
  assert.equal(clippedEmoji.text, Array.from(clippedEmoji.text).join(''));
  assert.ok(!/[\uD800-\uDFFF]/.test(clippedEmoji.text.replace(/\p{Emoji}/gu, '')));

  const cjk = '中文测试内容，包含多字节字符。\n'.repeat(400);
  const clippedCjk = normalizeQuickQaQuote(cjk);
  assert.ok(clippedCjk);
  assert.equal(clippedCjk.truncated, true);
  assert.ok(
    utf8ByteLength(`${clippedCjk.text}…`) <= MAX_QUICK_QA_QUOTE_BYTES,
    'truncated multi-line CJK text plus ellipsis must fit within 8,000 UTF-8 bytes',
  );
});

test('previewQuickQaQuote collapses whitespace and truncates cleanly', () => {
  assert.equal(previewQuickQaQuote('   \n\t  '), '');
  assert.equal(previewQuickQaQuote('hello\n\n  world\t!'), 'hello world !');
  assert.equal(previewQuickQaQuote({ text: 'alpha beta gamma' }, 10), 'alpha beta…');
  assert.equal(previewQuickQaQuote('😀😁😂😃😄', 3), '😀😁😂…');
});

test('formatQuickQaPrompt emits language-neutral Markdown quotes and stays within 16,000-byte import limit', () => {
  assert.equal(formatQuickQaPrompt('  What is this?  ', null), 'What is this?');
  assert.equal(
    formatQuickQaPrompt('Explain', { text: 'first\n\nsecond', truncated: false }),
    '> first\n>\n> second\n\nExplain',
  );
  assert.equal(
    formatQuickQaPrompt('Summarize', { text: 'very long text', truncated: true }),
    '> very long text…\n\nSummarize',
  );
  assert.equal(
    formatQuickQaPrompt('   ', { text: 'only context', truncated: false }),
    '> only context',
  );

  // Worst-case import boundary: max-size CJK quote + huge CJK/4-byte emoji question must never exceed 16,000 UTF-8 bytes.
  const hugeCjkQuote = normalizeQuickQaQuote('这是一段很长的中文引用内容\n'.repeat(500));
  assert.ok(hugeCjkQuote);
  const longCjkQuestion = '请详细解释这段中文引用的含义并举例说明。'.repeat(200);
  const combinedCjk = formatQuickQaPrompt(longCjkQuestion, hugeCjkQuote);
  assert.ok(
    utf8ByteLength(combinedCjk) <= MAX_QUICK_QA_IMPORT_BYTES,
    `combined CJK prompt (${utf8ByteLength(combinedCjk)} bytes) exceeded ${MAX_QUICK_QA_IMPORT_BYTES}`,
  );
  assert.ok(combinedCjk.endsWith(longCjkQuestion));

  const hugeEmojiQuote = normalizeQuickQaQuote('🚀'.repeat(4000));
  assert.ok(hugeEmojiQuote);
  const longEmojiQuestion = '🔥'.repeat(3000);
  const combinedEmoji = formatQuickQaPrompt(longEmojiQuestion, hugeEmojiQuote);
  assert.ok(
    utf8ByteLength(combinedEmoji) <= MAX_QUICK_QA_IMPORT_BYTES,
    `combined 4-byte emoji prompt (${utf8ByteLength(combinedEmoji)} bytes) exceeded ${MAX_QUICK_QA_IMPORT_BYTES}`,
  );
  assert.equal(Buffer.byteLength(combinedEmoji, 'utf8'), utf8ByteLength(combinedEmoji));
  assert.ok(combinedEmoji.endsWith(longEmojiQuestion));

  // Even a question that exceeds 16,000 bytes by itself is capped safely without splitting 4-byte code points.
  const oversizedQuestion = '🚀'.repeat(5000);
  const cappedOnly = formatQuickQaPrompt(oversizedQuestion, hugeEmojiQuote);
  assert.ok(Buffer.byteLength(cappedOnly, 'utf8') <= MAX_QUICK_QA_IMPORT_BYTES);
  assert.equal(Buffer.byteLength(cappedOnly, 'utf8'), MAX_QUICK_QA_IMPORT_BYTES);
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
  assert.deepEqual(received, [['first', { text: 'selected passage', truncated: false }]]);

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
