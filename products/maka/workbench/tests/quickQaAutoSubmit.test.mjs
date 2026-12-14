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
import { createQuickQuestionController } from '../../../../plugins/application/quick-qa/ui/questionCore.ts';
import {
  createSelectionRequestConsumer,
  MAX_QUICK_QA_QUOTE_BYTES,
  normalizeQuickQaQuote,
  QUICK_QA_DEFAULT_SYSTEM_PROMPT,
  utf8ByteLength,
} from '../app/quickQaSelection.ts';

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

test('selection auto-submit uses dedicated selection prompt with UI locale, clean user bubble, and switches to default prompt on follow-up', async () => {
  const storage = createMemoryStorage();
  const sampleCalls = [];
  let locale = 'zh-CN';
  let seq = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => locale,
    openBot: async () => 'bot-1',
    newId: () => `thread-${++seq}`,
    now: () => 1700000000000,
    beginSample: async (input) => {
      sampleCalls.push(input);
      const replyText =
        sampleCalls.length === 1
          ? 'Symbol.hasInstance 用于自定义 instanceof 的行为。'
          : '下面是一个 TypeScript 示例。';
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

  // 1. Selection auto-submit: clean text in user bubble (no template prefix, no duplicate quote) + Chinese UI locale instruction.
  const quote = normalizeQuickQaQuote('  Symbol.hasInstance  ');
  assert.ok(quote);
  await controller.askSelection(quote);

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

  // 2. Follow-up in the same thread must preserve context and switch back to the default system prompt.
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

  // 3. Fallback when UI locale is unavailable/empty.
  locale = '';
  await controller.askSelection({ text: 'ECONNRESET', truncated: false });
  assert.equal(sampleCalls.length, 3);
  assert.match(sampleCalls[2].system, /Respond in the user's language./);
  assert.equal(controller.thread()?.turns.length, 1);
  assert.notEqual(controller.thread()?.id, afterFirst.id);
});

test('manual ask preserves default prompt and does not interrupt an already-running manual stream', async () => {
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
  // Concurrent manual ask while running is ignored as before.
  await controller.ask('Ignored concurrent ask', null);
  gate.resolve();
  await firstRun;

  assert.equal(sampleCalls.length, 1);
  assert.equal(sampleCalls[0].system, QUICK_QA_DEFAULT_SYSTEM_PROMPT);
  assert.deepEqual(sampleCalls[0].messages, [{ role: 'user', content: 'What is Raft?' }]);
  assert.equal(controller.thread()?.turns[0]?.answer, 'Manual answer');
});

test('retriggering selection mid-stream aborts the old stream and blocks late chunks, finished events, and errors', async () => {
  const storage = createMemoryStorage();
  const sampleCalls = [];
  const firstPartialDelivered = deferred();
  const releaseOldChunk = deferred();
  const releaseOldError = deferred();
  let oldCancelled = false;
  let callIndex = 0;
  let seq = 0;

  const controller = createQuickQuestionController({
    createSignal: createTestSignal,
    storage,
    translate: (key) => key,
    getUiLocale: () => 'en',
    openBot: async () => 'bot-1',
    newId: () => `thread-${++seq}`,
    beginSample: async (input) => {
      sampleCalls.push(input);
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
            if (step === 1) {
              step = 2;
              firstPartialDelivered.resolve();
              await releaseOldChunk.promise;
              return { kind: 'progress', value: { text: ' LEAKED_OLD_CHUNK' } };
            }
            await releaseOldError.promise;
            throw new Error('LEAKED_OLD_ERROR');
          },
        };
      }
      let step = 0;
      return {
        cancel() {},
        async next() {
          if (step === 0) {
            step = 1;
            return { kind: 'progress', value: { text: 'Fresh ' } };
          }
          if (step === 1) {
            step = 2;
            return makeFinishedEvent('Fresh answer');
          }
          return null;
        },
      };
    },
  });

  const run1 = controller.askSelection({ text: 'First term', truncated: false });
  await firstPartialDelivered.promise;
  assert.equal(controller.running(), true);
  assert.equal(controller.thread()?.turns[0]?.answer, 'Old partial');

  // Trigger a new selection while run1 is still streaming.
  const run2 = controller.askSelection({ text: 'Second term', truncated: false });
  assert.equal(oldCancelled, true, 'old stream must be cancelled immediately');

  // Release late chunk & error from the superseded run while/after run2 executes.
  releaseOldChunk.resolve();
  releaseOldError.resolve();
  await Promise.all([run1, run2]);

  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(sampleCalls.length, 2);
  assert.equal(controller.thread()?.turns.length, 1);
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh answer');
  assert.ok(!controller.thread()?.turns[0]?.answer.includes('LEAKED_OLD_CHUNK'));
});

test('superseding selection while beginSample is still in flight cancels the late mutation immediately', async () => {
  const storage = createMemoryStorage();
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
  // Yield a couple of ticks so run1 reaches beginSample.
  await new Promise((r) => setTimeout(r, 10));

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

  // Blank selection must not fire a sample or wipe the existing thread.
  await controller.askSelection({ text: '   \n\t  ', truncated: false });
  assert.equal(sampleCalls.length, 1);
  assert.equal(controller.thread()?.id, existingId);

  // Oversized >8KB selection must be truncated cleanly within MAX_QUICK_QA_QUOTE_BYTES with ellipsis.
  const hugeCjk = '中文字段测试内容。'.repeat(600);
  await controller.askSelection({ text: hugeCjk, truncated: false });
  assert.equal(sampleCalls.length, 2);
  const sent = sampleCalls[1].messages[0].content;
  assert.ok(sent.endsWith('…'));
  assert.ok(utf8ByteLength(sent) <= MAX_QUICK_QA_QUOTE_BYTES);
  assert.equal(controller.thread()?.turns[0]?.question, sent);
});

test('one-shot selection mount simulation prevents duplicate submits on re-render/effect re-run and recovers cleanly after error', async () => {
  const storage = createMemoryStorage();
  const consumer = createSelectionRequestConsumer();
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

  const triggerPanelMount = async (params) => {
    if (!params.fromSelection || !params.quote) return;
    if (!consumer.consume(params.selectionRequestId, params)) return;
    await controller.askSelection(params.quote);
  };

  // First mount: fails with model unavailable error; repeated effect / re-render must NOT re-submit.
  const params1 = {
    fromSelection: true,
    quote: { text: 'ErrorCode 502', truncated: false },
    selectionRequestId: consumer.issue(),
  };
  await triggerPanelMount(params1);
  await triggerPanelMount(params1);
  await triggerPanelMount(params1);

  assert.equal(sampleCount, 1);
  assert.match(controller.error(), /Select a model for Maka Bot first\./);
  assert.equal(controller.running(), false);

  // New selection trigger clears prior error and succeeds cleanly.
  const params2 = {
    fromSelection: true,
    quote: { text: 'ErrorCode 502', truncated: false },
    selectionRequestId: consumer.issue(),
  };
  await triggerPanelMount(params2);
  await triggerPanelMount(params2);

  assert.equal(sampleCount, 2);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Recovered answer');
});
