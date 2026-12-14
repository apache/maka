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
  createQuickQuestionController,
  describeQuickQaResponseLanguage,
  formatQuickQaSelectionText,
  MAX_SELECTION_TEXT_BYTES,
  QUICK_QA_DEFAULT_SYSTEM_PROMPT,
  utf8ByteLength,
} from '../../../../plugins/application/quick-qa/ui/questionCore.ts';

function createTestSignal(initial) {
  let value = initial;
  const accessor = () => value;
  accessor.set = (next) => {
    value = next;
  };
  return accessor;
}

function createMemoryStorage() {
  const map = new Map();
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
    async removeItem(key) {
      map.delete(key);
    },
    async keys() {
      return [...map.keys()];
    },
  };
}

function makeFinishedEvent(text, modelId = 'test-model') {
  return {
    kind: 'finished',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: {
            kind: 'success',
            value: {
              modelId,
              text,
              usage: { inputTokens: 12, outputTokens: 20 },
              durationMs: 40,
            },
          },
        },
      },
    },
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('formatQuickQaSelectionText enforces plain-text 8KB UTF-8 budget without deducting blockquote overhead', () => {
  assert.equal(formatQuickQaSelectionText({ text: '   \r\n\t  ', truncated: false }), '');
  assert.equal(
    formatQuickQaSelectionText({ text: '  line 1\r\nline 2\rline 3  ', truncated: false }),
    'line 1\nline 2\nline 3',
  );
  assert.equal(
    formatQuickQaSelectionText({ text: 'trimmed quote', truncated: true }),
    'trimmed quote…',
  );
  assert.equal(
    formatQuickQaSelectionText({ text: 'already marked…', truncated: true }),
    'already marked…',
  );

  // Multi-line text that fits within 8,000 plain UTF-8 bytes (e.g. 250 lines x 25 bytes = 6,249 bytes),
  // even though adding "> " per line would have exceeded 6,700+ bytes; also test 1,200 short lines
  // (6,000 plain bytes vs 8,400 blockquote bytes) to guarantee no premature blockquote truncation.
  const manyShortLines = Array.from({ length: 1200 }, () => 'abcd').join('\n');
  assert.equal(utf8ByteLength(manyShortLines), 5999);
  assert.equal(
    formatQuickQaSelectionText({ text: manyShortLines, truncated: false }),
    manyShortLines,
  );

  // Multi-line CJK exceeding 8,000 plain bytes is truncated cleanly within budget with ellipsis.
  const oversizedMultiLineCjk = Array.from({ length: 400 }, () => '中文多行测试片段。').join('\n');
  assert.ok(utf8ByteLength(oversizedMultiLineCjk) > MAX_SELECTION_TEXT_BYTES);
  const clippedCjk = formatQuickQaSelectionText({ text: oversizedMultiLineCjk, truncated: false });
  assert.ok(clippedCjk.endsWith('…'));
  assert.ok(utf8ByteLength(clippedCjk) <= MAX_SELECTION_TEXT_BYTES);
  assert.ok(utf8ByteLength(clippedCjk) >= MAX_SELECTION_TEXT_BYTES - 30);

  // 4-byte emoji truncation preserves valid surrogate pairs.
  const oversizedEmoji = '🚀'.repeat(3000);
  const clippedEmoji = formatQuickQaSelectionText({ text: oversizedEmoji, truncated: false });
  assert.ok(clippedEmoji.endsWith('…'));
  assert.ok(utf8ByteLength(clippedEmoji) <= MAX_SELECTION_TEXT_BYTES);
  assert.equal(clippedEmoji, Array.from(clippedEmoji).join(''));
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
  assert.match(fallbackPrompt, /Respond in the user's language\./);
});

test('selection auto-submit uses dedicated prompt following runtime locale changes, clean user bubble, and switches to default prompt on follow-up', async () => {
  const storage = createMemoryStorage();
  const sampleCalls = [];
  const localeSignal = createTestSignal('zh-CN');
  let seq = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => localeSignal(),
    openBot: async () => 'bot-1',
    newId: () => `thread-${++seq}`,
    now: () => 1700000000000,
    beginSample: async (input) => {
      sampleCalls.push(input);
      const replyText =
        sampleCalls.length === 1
          ? 'Symbol.hasInstance 用于自定义 instanceof 的行为。'
          : sampleCalls.length === 2
            ? '下面是一个 TypeScript 示例。'
            : 'Reply ' + sampleCalls.length;
      let step = 0;
      return {
        cancel() {},
        async next() {
          if (step === 0) {
            step = 1;
            return { kind: 'progress', value: { text: replyText } };
          }
          if (step === 1) {
            step = 2;
            return makeFinishedEvent(replyText);
          }
          return null;
        },
      };
    },
  });

  // 1. Selection auto-submit in zh-CN.
  await controller.askSelection({ text: '  Symbol.hasInstance  ', truncated: false });

  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(sampleCalls.length, 1);
  assert.match(sampleCalls[0].system, /selected this text for a quick lookup/i);
  assert.ok(sampleCalls[0].system.includes('Respond in Simplified Chinese (zh-CN).'));
  assert.deepEqual(sampleCalls[0].messages, [{ role: 'user', content: 'Symbol.hasInstance' }]);

  const afterFirst = controller.thread();
  assert.ok(afterFirst);
  assert.equal(afterFirst.turns.length, 1);
  assert.equal(afterFirst.turns[0].question, 'Symbol.hasInstance');
  assert.equal(afterFirst.turns[0].quote, undefined);
  assert.equal(afterFirst.turns[0].answer, 'Symbol.hasInstance 用于自定义 instanceof 的行为。');

  // 2. Follow-up in the same thread preserves context and switches back to the default system prompt.
  await controller.ask('给个 TypeScript 例子', controller.thread(), null);

  assert.equal(sampleCalls.length, 2);
  assert.equal(sampleCalls[1].system, QUICK_QA_DEFAULT_SYSTEM_PROMPT);
  assert.deepEqual(sampleCalls[1].messages, [
    { role: 'user', content: 'Symbol.hasInstance' },
    { role: 'assistant', content: 'Symbol.hasInstance 用于自定义 instanceof 的行为。' },
    { role: 'user', content: '给个 TypeScript 例子' },
  ]);
  assert.equal(controller.thread()?.id, afterFirst.id);
  assert.equal(controller.thread()?.turns.length, 2);

  // 3. Switching runtime UI locale updates subsequent selection prompts immediately.
  localeSignal.set('ja');
  await controller.askSelection({ text: 'AbortController', truncated: false });
  assert.equal(sampleCalls.length, 3);
  assert.ok(sampleCalls[2].system.includes('Respond in Japanese (ja).'));
  assert.equal(controller.thread()?.turns.length, 1);
  assert.notEqual(controller.thread()?.id, afterFirst.id);

  // 4. Empty runtime locale falls back gracefully.
  localeSignal.set('');
  await controller.askSelection({ text: 'ECONNRESET', truncated: false });
  assert.equal(sampleCalls.length, 4);
  assert.match(sampleCalls[3].system, /Respond in the user's language\./);
});

test('manual ask preserves default prompt and ignores concurrent manual asks while running', async () => {
  const storage = createMemoryStorage();
  const sampleCalls = [];
  const gate = deferred();

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'zh-CN',
    openBot: async () => 'bot-1',
    beginSample: async (input) => {
      sampleCalls.push(input);
      let step = 0;
      return {
        cancel() {},
        async next() {
          if (step === 0) {
            step = 1;
            await gate.promise;
            return makeFinishedEvent('Manual answer');
          }
          return null;
        },
      };
    },
  });

  const firstRun = controller.ask('What is Raft?', null);
  assert.equal(controller.running(), true);
  await controller.ask('Ignored concurrent ask', null);
  gate.resolve();
  await firstRun;

  assert.equal(sampleCalls.length, 1);
  assert.equal(sampleCalls[0].system, QUICK_QA_DEFAULT_SYSTEM_PROMPT);
  assert.deepEqual(sampleCalls[0].messages, [{ role: 'user', content: 'What is Raft?' }]);
  assert.equal(controller.thread()?.turns[0]?.answer, 'Manual answer');
});

test('retriggering selection mid-stream blocks late progress chunk from superseded stream', async () => {
  const storage = createMemoryStorage();
  const firstPartialDelivered = deferred();
  const releaseLateProgress = deferred();
  let oldCancelled = false;
  let lateProgressReturned = false;
  let callIndex = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'en',
    openBot: async () => 'bot-1',
    beginSample: async () => {
      const idx = ++callIndex;
      if (idx === 1) {
        let step = 0;
        return {
          cancel() {
            oldCancelled = true;
          },
          async next() {
            if (step === 0) {
              step = 1;
              return { kind: 'progress', value: { text: 'Old partial' } };
            }
            firstPartialDelivered.resolve();
            await releaseLateProgress.promise;
            lateProgressReturned = true;
            return { kind: 'progress', value: { text: ' LEAKED_OLD_CHUNK' } };
          },
        };
      }
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('Fresh progress answer');
        },
      };
    },
  });

  const run1 = controller.askSelection({ text: 'First term', truncated: false });
  await firstPartialDelivered.promise;
  assert.equal(controller.thread()?.turns[0]?.answer, 'Old partial');

  const run2 = controller.askSelection({ text: 'Second term', truncated: false });
  assert.equal(oldCancelled, true);
  releaseLateProgress.resolve();
  await Promise.all([run1, run2]);

  assert.equal(lateProgressReturned, true, 'late progress branch must have actually executed');
  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns.length, 1);
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh progress answer');
  assert.ok(!controller.thread()?.turns[0]?.answer.includes('LEAKED_OLD_CHUNK'));
});

test('retriggering selection mid-stream blocks late finished event from superseded stream', async () => {
  const storage = createMemoryStorage();
  const firstPartialDelivered = deferred();
  const releaseLateFinished = deferred();
  const secondStreamGate = deferred();
  let oldCancelled = false;
  let lateFinishedReturned = false;
  let callIndex = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'en',
    openBot: async () => 'bot-1',
    beginSample: async () => {
      const idx = ++callIndex;
      if (idx === 1) {
        let step = 0;
        return {
          cancel() {
            oldCancelled = true;
          },
          async next() {
            if (step === 0) {
              step = 1;
              return { kind: 'progress', value: { text: 'Old partial' } };
            }
            firstPartialDelivered.resolve();
            await releaseLateFinished.promise;
            lateFinishedReturned = true;
            return makeFinishedEvent('LEAKED_OLD_FINAL');
          },
        };
      }
      let step = 0;
      return {
        cancel() {},
        async next() {
          if (step === 0) {
            step = 1;
            await secondStreamGate.promise;
            return makeFinishedEvent('Fresh final answer');
          }
          return null;
        },
      };
    },
  });

  const run1 = controller.askSelection({ text: 'First term', truncated: false });
  await firstPartialDelivered.promise;

  const run2 = controller.askSelection({ text: 'Second term', truncated: false });
  assert.equal(oldCancelled, true);

  // Release superseded stream's late finished event while run2 is still active.
  releaseLateFinished.resolve();
  await run1;

  assert.equal(lateFinishedReturned, true, 'late finished branch must have actually executed');
  assert.equal(
    controller.running(),
    true,
    'superseded finished event must not clear active running state',
  );
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, '');

  secondStreamGate.resolve();
  await run2;

  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh final answer');
});

test('retriggering selection mid-stream blocks late error rejection from superseded stream', async () => {
  const storage = createMemoryStorage();
  const firstPartialDelivered = deferred();
  const releaseLateError = deferred();
  let oldCancelled = false;
  let lateErrorThrown = false;
  let callIndex = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'en',
    openBot: async () => 'bot-1',
    beginSample: async () => {
      const idx = ++callIndex;
      if (idx === 1) {
        let step = 0;
        return {
          cancel() {
            oldCancelled = true;
          },
          async next() {
            if (step === 0) {
              step = 1;
              return { kind: 'progress', value: { text: 'Old partial' } };
            }
            firstPartialDelivered.resolve();
            await releaseLateError.promise;
            lateErrorThrown = true;
            throw new Error('LEAKED_OLD_ERROR');
          },
        };
      }
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('Fresh clean answer');
        },
      };
    },
  });

  const run1 = controller.askSelection({ text: 'First term', truncated: false });
  await firstPartialDelivered.promise;

  const run2 = controller.askSelection({ text: 'Second term', truncated: false });
  assert.equal(oldCancelled, true);
  releaseLateError.resolve();
  await Promise.all([run1, run2]);

  assert.equal(lateErrorThrown, true, 'late error rejection branch must have actually executed');
  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh clean answer');
});

test('superseding selection while beginSample is still in flight cancels the late mutation immediately', async () => {
  const storage = createMemoryStorage();
  const beginEntered = deferred();
  const slowBegin = deferred();
  let slowMutationCancelled = false;
  let callIndex = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'zh-CN',
    openBot: async () => 'bot-1',
    beginSample: async () => {
      const idx = ++callIndex;
      if (idx === 1) {
        beginEntered.resolve();
        await slowBegin.promise;
        return {
          cancel() {
            slowMutationCancelled = true;
          },
          async next() {
            return { kind: 'progress', value: { text: 'SHOULD_NEVER_APPEAR' } };
          },
        };
      }
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('Newer answer');
        },
      };
    },
  });

  const run1 = controller.askSelection({ text: 'Slow first', truncated: false });
  await beginEntered.promise;

  const run2 = controller.askSelection({ text: 'Fast second', truncated: false });
  await run2;

  slowBegin.resolve();
  await run1;

  assert.equal(slowMutationCancelled, true);
  assert.equal(controller.thread()?.turns[0]?.question, 'Fast second');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Newer answer');
});

test('blank selection is ignored without disturbing existing state and oversized selection is safely truncated', async () => {
  const storage = createMemoryStorage();
  const sampleCalls = [];

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'zh-CN',
    openBot: async () => 'bot-1',
    beginSample: async (input) => {
      sampleCalls.push(input);
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('OK');
        },
      };
    },
  });

  await controller.ask('Existing question', null);
  const existingId = controller.thread()?.id;

  await controller.askSelection({ text: '   \n\t  ', truncated: false });
  assert.equal(sampleCalls.length, 1);
  assert.equal(controller.thread()?.id, existingId);

  const hugeCjk = '中文字段测试内容。'.repeat(600);
  await controller.askSelection({ text: hugeCjk, truncated: false });
  assert.equal(sampleCalls.length, 2);
  const sent = sampleCalls[1].messages[0].content;
  assert.ok(sent.endsWith('…'));
  assert.ok(utf8ByteLength(sent) <= MAX_SELECTION_TEXT_BYTES);
  assert.equal(controller.thread()?.turns[0]?.question, sent);
});

test('monotonic selection request guard prevents duplicate submits on re-render and recovers cleanly after error', async () => {
  const storage = createMemoryStorage();
  let sampleCount = 0;
  let shouldFail = true;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'zh-CN',
    openBot: async () => 'bot-1',
    beginSample: async () => {
      sampleCount += 1;
      if (shouldFail) {
        shouldFail = false;
        return {
          cancel() {},
          async next() {
            return {
              kind: 'finished',
              reply: {
                receipt: {
                  kind: 'returned',
                  result: { kind: 'failed', diagnostic: 'agent_sample_model_unavailable' },
                },
              },
            };
          },
        };
      }
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('Recovered answer');
        },
      };
    },
  });

  let nextSelectionRequest = 0;
  let lastConsumedSelectionRequest = 0;
  const issueSelectionRequest = () => ++nextSelectionRequest;
  const consumeSelectionRequest = (requestId) => {
    if (typeof requestId !== 'number' || requestId <= lastConsumedSelectionRequest) return false;
    lastConsumedSelectionRequest = requestId;
    return true;
  };

  const triggerPanelMount = async (params) => {
    if (!params.fromSelection || !params.quote) return;
    if (!consumeSelectionRequest(params.selectionRequestId)) return;
    await controller.askSelection(params.quote);
  };

  const params1 = {
    fromSelection: true,
    quote: { text: 'ErrorCode 502', truncated: false },
    selectionRequestId: issueSelectionRequest(),
  };
  await triggerPanelMount(params1);
  await triggerPanelMount(params1);

  assert.equal(sampleCount, 1);
  assert.match(controller.error(), /Select a model for Maka Bot first\./);
  assert.equal(controller.running(), false);

  const params2 = {
    fromSelection: true,
    quote: { text: 'ErrorCode 502', truncated: false },
    selectionRequestId: issueSelectionRequest(),
  };
  await triggerPanelMount(params2);
  await triggerPanelMount(params2);
  // Stale out-of-order older request id must be ignored.
  await triggerPanelMount(params1);

  assert.equal(sampleCount, 2);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Recovered answer');
});
