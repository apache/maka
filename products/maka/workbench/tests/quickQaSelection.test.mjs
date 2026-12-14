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
  buildQuickQaSelectionSystemPrompt,
  buildQuickQaSystemPrompt,
  createQuickQaSelectionBridge,
  createSelectionRequestConsumer,
  describeQuickQaResponseLanguage,
  formatQuickQaPrompt,
  formatQuickQaSelectionText,
  getQuickQaSelectionBridge,
  GLOBAL_QUICK_QA_SELECTION_KEY,
  MAX_QUICK_QA_IMPORT_BYTES,
  MAX_QUICK_QA_QUOTE_BYTES,
  normalizeQuickQaQuote,
  previewQuickQaQuote,
  QUICK_QA_DEFAULT_SYSTEM_PROMPT,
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

test('normalizeQuickQaQuote enforces UTF-8 byte budget without splitting CJK or 4-byte emoji code points', () => {
  const emojis = '🚀'.repeat(3000);
  const clippedEmoji = normalizeQuickQaQuote(emojis);
  assert.ok(clippedEmoji);
  assert.equal(clippedEmoji.truncated, true);
  assert.ok(
    utf8ByteLength(formatQuickQaPrompt('', clippedEmoji)) <= MAX_QUICK_QA_QUOTE_BYTES,
    'formatted 4-byte emoji quote must fit within quote byte budget',
  );
  // Ensure no unpaired UTF-16 surrogates remain after truncation.
  assert.equal(clippedEmoji.text, Array.from(clippedEmoji.text).join(''));
  assert.ok(!/[\uD800-\uDFFF]/.test(clippedEmoji.text.replace(/\p{Emoji}/gu, '')));

  const cjk = '中文测试内容，包含多字节字符。\n'.repeat(400);
  const clippedCjk = normalizeQuickQaQuote(cjk);
  assert.ok(clippedCjk);
  assert.equal(clippedCjk.truncated, true);
  assert.ok(
    utf8ByteLength(formatQuickQaPrompt('', clippedCjk)) <= MAX_QUICK_QA_QUOTE_BYTES,
    'formatted multi-line CJK quote must fit within quote byte budget',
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

test('formatQuickQaSelectionText trims, enforces 8KB UTF-8 limit, and marks truncation cleanly', () => {
  assert.equal(formatQuickQaSelectionText({ text: '   \r\n\t  ', truncated: false }), '');
  assert.equal(
    formatQuickQaSelectionText({ text: '  Symbol.hasInstance  ', truncated: false }),
    'Symbol.hasInstance',
  );
  assert.equal(
    formatQuickQaSelectionText({ text: 'trimmed quote', truncated: true }),
    'trimmed quote…',
  );
  assert.equal(
    formatQuickQaSelectionText({ text: 'already marked…', truncated: true }),
    'already marked…',
  );

  const oversizedEmoji = '🚀'.repeat(3000);
  const formattedEmoji = formatQuickQaSelectionText({ text: oversizedEmoji, truncated: false });
  assert.ok(formattedEmoji.endsWith('…'));
  assert.ok(utf8ByteLength(formattedEmoji) <= MAX_QUICK_QA_QUOTE_BYTES);
  assert.equal(formattedEmoji, Array.from(formattedEmoji).join(''));
});

test('buildQuickQaSystemPrompt separates selection lookup from manual/follow-up prompts and follows UI locale', () => {
  assert.equal(buildQuickQaSystemPrompt(), QUICK_QA_DEFAULT_SYSTEM_PROMPT);
  assert.equal(
    buildQuickQaSystemPrompt({ selectionOnly: false, uiLocale: 'zh-CN' }),
    QUICK_QA_DEFAULT_SYSTEM_PROMPT,
  );

  const zhCnPrompt = buildQuickQaSystemPrompt({ selectionOnly: true, uiLocale: 'zh-CN' });
  assert.notEqual(zhCnPrompt, QUICK_QA_DEFAULT_SYSTEM_PROMPT);
  assert.match(zhCnPrompt, /selected this text for a quick lookup/i);
  assert.match(zhCnPrompt, /term, concept, code snippet, error message, or statement/i);
  assert.match(zhCnPrompt, /itself a question/i);
  assert.ok(zhCnPrompt.includes('Respond in Simplified Chinese (zh-CN).'));

  assert.equal(describeQuickQaResponseLanguage('zh_TW.UTF-8'), 'Traditional Chinese (zh-TW)');
  assert.equal(describeQuickQaResponseLanguage('zh-Hant-HK'), 'Traditional Chinese (zh-HK)');
  assert.equal(describeQuickQaResponseLanguage('en'), 'English');
  assert.equal(describeQuickQaResponseLanguage('en-GB'), 'English (en-GB)');
  assert.equal(describeQuickQaResponseLanguage('ja'), 'Japanese (ja)');
  assert.equal(describeQuickQaResponseLanguage('pt-BR'), 'Brazilian Portuguese (pt-BR)');
  assert.equal(describeQuickQaResponseLanguage('nl-NL'), 'the language for locale "nl-NL"');
  assert.equal(describeQuickQaResponseLanguage(''), null);
  assert.equal(describeQuickQaResponseLanguage('   '), null);
  assert.equal(describeQuickQaResponseLanguage('invalid locale tag!!'), null);

  const fallbackPrompt = buildQuickQaSelectionSystemPrompt(null);
  assert.match(fallbackPrompt, /Respond in the user's language./);
});

test('createSelectionRequestConsumer guarantees one-shot consumption and rejects stale or duplicate requests', () => {
  const consumer = createSelectionRequestConsumer();
  const id1 = consumer.issue();
  const id2 = consumer.issue();
  assert.ok(id2 > id1);

  const params1 = { fromSelection: true };
  assert.equal(consumer.consume(id1, params1), true);
  // Re-render / effect re-run with same request id must not re-trigger.
  assert.equal(consumer.consume(id1, params1), false);
  // Newer request id succeeds once.
  const params2 = { fromSelection: true };
  assert.equal(consumer.consume(id2, params2), true);
  assert.equal(consumer.consume(id2, params2), false);
  // Late out-of-order older request id must be ignored.
  assert.equal(consumer.consume(id1, { fromSelection: true }), false);

  // Fallback object-token deduplication when no explicit numeric requestId is supplied.
  const tokenOnly = { fromSelection: true };
  assert.equal(consumer.consume(undefined, tokenOnly), true);
  assert.equal(consumer.consume(undefined, tokenOnly), false);
  assert.equal(consumer.consume(undefined, undefined), false);
});
