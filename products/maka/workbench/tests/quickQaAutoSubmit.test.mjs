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
  createSelectionAutoSubmitRequest,
  describeQuickQaResponseLanguage,
  filterQuickQaHistoryItems,
  promoteQuickThread,
  QUICK_QA_DEFAULT_SYSTEM_PROMPT,
  triggerSelectionAutoSubmit,
} from '../../../../plugins/application/quick-qa/ui/questionCore.ts';
import { matchOf } from '../../../../plugins/shared/quick-search.ts';
import {
  createQuickQaSelectionBridge,
  formatQuickQaPrompt,
  MAX_QUICK_QA_QUOTE_BYTES,
  normalizeQuickQaQuote,
  previewQuickQaQuote,
  QUICK_QA_HISTORY_DETAIL_CHARS,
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

function createTestController(overrides = {}) {
  return createQuickQuestionController({
    createSignal: createTestSignal,
    storage: createMemoryStorage(),
    translate: (key) => key,
    formatPrompt: formatQuickQaPrompt,
    normalizeSelection: normalizeQuickQaQuote,
    openBaka: async () => 'baka-1',
    ...overrides,
  });
}

test('cancelled history loads do not start another local storage batch', async () => {
  const storage = createMemoryStorage();
  let active = true;
  const controller = createTestController({ storage });
  const thread = { id: 'local', updatedAt: 1, turns: [{ question: 'Q', answer: 'A' }] };
  const key = 'maka.quick-history.baka-1.local';
  await storage.setItem(key, JSON.stringify(thread));
  const reads = [];
  const get = storage.getItem;
  storage.getItem = async (key) => {
    reads.push(key);
    return get(key);
  };
  const keys = storage.keys;
  storage.keys = async () => {
    active = false;
    return keys();
  };
  assert.deepEqual(await controller.list(() => active), []);
  assert.deepEqual(reads, []);
  assert.deepEqual(await controller.list(), [thread]);
  assert.deepEqual(reads, [key]);
});

test('bridge.open -> askSelection -> beginSample preserves 5,999-byte multi-line and exact 8,000-byte ASCII selections and safely truncates larger UTF-8/emoji inputs', async () => {
  const sampleCalls = [];
  const bridge = createQuickQaSelectionBridge();
  const pendingRuns = [];

  const controller = createTestController({
    getUiLocale: () => 'en',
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

  bridge.register({
    open(quote) {
      const params = {
        fromSelection: true,
        selectionRequest: createSelectionAutoSubmitRequest(quote),
      };
      pendingRuns.push(
        new Promise((resolve) => {
          triggerSelectionAutoSubmit(params, async (q) => {
            await controller.askSelection(q);
            resolve();
          });
        }),
      );
      return true;
    },
  });

  // 1. 1,200 lines of "abcd" (5,999 plain bytes) must arrive intact without blockquote truncation.
  const manyShortLines = Array.from({ length: 1200 }, () => 'abcd').join('\n');
  assert.equal(utf8ByteLength(manyShortLines), 5999);
  assert.equal(bridge.open(manyShortLines), true);
  await pendingRuns.at(-1);
  assert.equal(sampleCalls.at(-1).messages[0].content, manyShortLines);

  // 2. Exactly 8,000 plain ASCII bytes must arrive intact (not clipped to 7,995 + ellipsis).
  const exactAscii = 'a'.repeat(MAX_QUICK_QA_QUOTE_BYTES);
  assert.equal(bridge.open(exactAscii), true);
  await pendingRuns.at(-1);
  assert.equal(sampleCalls.at(-1).messages[0].content, exactAscii);
  assert.equal(utf8ByteLength(sampleCalls.at(-1).messages[0].content), MAX_QUICK_QA_QUOTE_BYTES);

  // 3. 8,001 plain ASCII bytes truncates cleanly to 7,997 + 3-byte ellipsis = 8,000 bytes.
  assert.equal(bridge.open('a'.repeat(MAX_QUICK_QA_QUOTE_BYTES + 1)), true);
  await pendingRuns.at(-1);
  const clippedAscii = sampleCalls.at(-1).messages[0].content;
  assert.ok(clippedAscii.endsWith('…'));
  assert.equal(utf8ByteLength(clippedAscii), MAX_QUICK_QA_QUOTE_BYTES);

  // 4. Multi-line CJK and 4-byte emoji selections >8,000 bytes truncate safely within 8,000 bytes.
  const oversizedMultiLineCjk = Array.from({ length: 400 }, () => '中文多行测试片段。').join('\n');
  assert.equal(bridge.open(oversizedMultiLineCjk), true);
  await pendingRuns.at(-1);
  const clippedCjk = sampleCalls.at(-1).messages[0].content;
  assert.ok(clippedCjk.endsWith('…'));
  assert.ok(utf8ByteLength(clippedCjk) <= MAX_QUICK_QA_QUOTE_BYTES);

  assert.equal(bridge.open('🚀'.repeat(3000)), true);
  await pendingRuns.at(-1);
  const clippedEmoji = sampleCalls.at(-1).messages[0].content;
  assert.ok(clippedEmoji.endsWith('…'));
  assert.ok(utf8ByteLength(clippedEmoji) <= MAX_QUICK_QA_QUOTE_BYTES);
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
  const sampleCalls = [];
  const localeSignal = createTestSignal('zh-CN');
  let seq = 0;

  const controller = createTestController({
    getUiLocale: () => localeSignal(),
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

  // Follow-up in the same thread preserves context and switches back to the default system prompt.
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

  // Runtime locale change updates subsequent selection prompts immediately.
  localeSignal.set('ja');
  await controller.askSelection({ text: 'AbortController', truncated: false });
  assert.equal(sampleCalls.length, 3);
  assert.ok(sampleCalls[2].system.includes('Respond in Japanese (ja).'));
  assert.equal(controller.thread()?.turns.length, 1);
  assert.notEqual(controller.thread()?.id, afterFirst.id);

  // Empty runtime locale falls back gracefully.
  localeSignal.set('');
  await controller.askSelection({ text: 'ECONNRESET', truncated: false });
  assert.equal(sampleCalls.length, 4);
  assert.match(sampleCalls[3].system, /Respond in the user's language\./);
});

test('manual ask preserves default prompt and ignores concurrent manual asks while running', async () => {
  const sampleCalls = [];
  const gate = deferred();

  const controller = createTestController({
    getUiLocale: () => 'zh-CN',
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
  const firstPartialDelivered = deferred();
  const releaseLateProgress = deferred();
  let oldCancelled = false;
  let lateProgressReturned = false;
  let callIndex = 0;

  const controller = createTestController({
    getUiLocale: () => 'en',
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

  assert.equal(lateProgressReturned, true);
  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns.length, 1);
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh progress answer');
  assert.ok(!controller.thread()?.turns[0]?.answer.includes('LEAKED_OLD_CHUNK'));
});

test('retriggering selection mid-stream blocks late finished event from superseded stream', async () => {
  const firstPartialDelivered = deferred();
  const releaseLateFinished = deferred();
  const secondStreamGate = deferred();
  let oldCancelled = false;
  let lateFinishedReturned = false;
  let callIndex = 0;

  const controller = createTestController({
    getUiLocale: () => 'en',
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

  releaseLateFinished.resolve();
  await run1;

  assert.equal(lateFinishedReturned, true);
  assert.equal(controller.running(), true);
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, '');

  secondStreamGate.resolve();
  await run2;

  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh final answer');
});

test('retriggering selection mid-stream blocks late error rejection from superseded stream', async () => {
  const firstPartialDelivered = deferred();
  const releaseLateError = deferred();
  let oldCancelled = false;
  let lateErrorThrown = false;
  let callIndex = 0;

  const controller = createTestController({
    getUiLocale: () => 'en',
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

  assert.equal(lateErrorThrown, true);
  assert.equal(controller.running(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.turns[0]?.question, 'Second term');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Fresh clean answer');
});

test('superseding selection while beginSample is still in flight cancels the late mutation immediately', async () => {
  const beginEntered = deferred();
  const slowBegin = deferred();
  let slowMutationCancelled = false;
  let callIndex = 0;

  const controller = createTestController({
    getUiLocale: () => 'zh-CN',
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

test('blank selection is ignored without disturbing existing state', async () => {
  const sampleCalls = [];

  const controller = createTestController({
    getUiLocale: () => 'zh-CN',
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
});

test('request-owned one-shot flag prevents duplicate submit across remounts and hot-reload re-activations with preserved panel.params', async () => {
  let sampleCount = 0;
  let shouldFail = true;
  const pending = [];

  const makeActivatedController = () =>
    createTestController({
      getUiLocale: () => 'zh-CN',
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

  const firstActivation = makeActivatedController();
  const preservedParams = {
    fromSelection: true,
    selectionRequest: createSelectionAutoSubmitRequest({ text: 'ErrorCode 502', truncated: false }),
  };

  // First mount triggers once; repeated renders with the same params do not re-trigger.
  assert.equal(
    triggerSelectionAutoSubmit(preservedParams, (q) => {
      pending.push(firstActivation.askSelection(q));
    }),
    true,
  );
  assert.equal(triggerSelectionAutoSubmit(preservedParams, firstActivation.askSelection), false);
  await Promise.all(pending);

  assert.equal(sampleCount, 1);
  assert.match(firstActivation.error(), /Select a model for Baka first\./);

  // Simulate plugin hot-reload / re-activation: brand new activate() controller instance remounts
  // QuickQaPanelView with the preserved panel.params — must NOT re-submit the already-consumed request.
  const reactivated = makeActivatedController();
  assert.equal(triggerSelectionAutoSubmit(preservedParams, reactivated.askSelection), false);
  assert.equal(sampleCount, 1);
  assert.equal(reactivated.thread(), null);

  // A fresh selection creates a new request object and succeeds cleanly.
  const nextParams = {
    fromSelection: true,
    selectionRequest: createSelectionAutoSubmitRequest({ text: 'ErrorCode 502', truncated: false }),
  };
  let nextDone;
  assert.equal(
    triggerSelectionAutoSubmit(nextParams, (q) => {
      nextDone = reactivated.askSelection(q);
    }),
    true,
  );
  await nextDone;

  assert.equal(sampleCount, 2);
  assert.equal(reactivated.error(), '');
  assert.equal(reactivated.thread()?.turns[0]?.answer, 'Recovered answer');
});

test('promoteQuickThread cleans up the imported old thread but skips openMainSession when a new selection supersedes the thread mid-promote', async () => {
  const storage = createMemoryStorage();
  const importEntered = deferred();
  const finishImport = deferred();
  let seq = 0;
  const openMainCalls = [];
  const removedThreadIds = [];

  const controller = createTestController({
    storage,
    getUiLocale: () => 'en',
    newId: () => `thread-${++seq}`,
    beginSample: async (input) => {
      const prompt = input.messages.at(-1).content;
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return makeFinishedEvent('Answer for ' + prompt);
        },
      };
    },
  });

  await controller.askSelection({ text: 'Old selection', truncated: false });
  const oldThreadId = controller.thread()?.id;
  assert.equal(oldThreadId, 'thread-1');

  const promoting = createTestSignal(false);
  let promoted = null;
  const promotePromise = promoteQuickThread({
    thread: controller.thread,
    running: controller.running,
    error: controller.error,
    promoting,
    getPromoted: () => promoted,
    setPromoted: (next) => {
      promoted = next;
    },
    findExistingSessionId: async () => undefined,
    importThread: async () => {
      importEntered.resolve();
      await finishImport.promise;
      return 'formal-session-1';
    },
    removeLocal: async (id) => {
      removedThreadIds.push(id);
      await controller.remove(id);
    },
    openMainSession: async (id) => {
      openMainCalls.push(id);
      return true;
    },
    openFailedMessage: () => 'Could not open the conversation.',
  });

  await importEntered.promise;
  assert.equal(promoting(), true);

  // User triggers a brand-new selection lookup while the old thread's import is still in flight.
  await controller.askSelection({ text: 'New selection', truncated: false });
  assert.equal(controller.thread()?.id, 'thread-2');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Answer for New selection');

  // Now the old thread's import resolves: local record is cleaned up, but openMainSession must NOT be called.
  finishImport.resolve();
  await promotePromise;

  assert.deepEqual(removedThreadIds, ['thread-1']);
  assert.deepEqual(openMainCalls, []);
  assert.equal(promoted, null);
  assert.equal(promoting(), false);
  assert.equal(controller.error(), '');
  assert.equal(controller.thread()?.id, 'thread-2');
  assert.equal(controller.thread()?.turns[0]?.question, 'New selection');
  assert.equal(controller.thread()?.turns[0]?.answer, 'Answer for New selection');
});

test('history search matches keywords beyond the 80-char display truncation while capping displayed titles to 80 chars', () => {
  const longQuestion =
    'Multi-line diagnostic output that starts with a verbose prefix spanning well past eighty characters\n' +
    'followed by root cause code ECONNRESET during upstream TLS handshake';
  assert.ok(longQuestion.length > QUICK_QA_HISTORY_DETAIL_CHARS);

  const items = [
    {
      id: 'local-1',
      title: longQuestion,
      updatedAt: 200,
      local: {
        id: 'local-1',
        updatedAt: 200,
        turns: [{ question: longQuestion, answer: 'Connection reset by peer.' }],
      },
    },
    {
      id: 'session-1',
      title: 'Synced conversation about TCP timeouts',
      updatedAt: 100,
    },
  ];

  const matched = filterQuickQaHistoryItems(items, 'ECONNRESET', matchOf, (title) =>
    previewQuickQaQuote(title, QUICK_QA_HISTORY_DETAIL_CHARS),
  );
  assert.equal(matched.length, 1);
  assert.equal(matched[0].item.id, 'local-1');
  assert.ok(matched[0].displayTitle.endsWith('…'));
  assert.ok(!matched[0].displayTitle.includes('\n'));
  assert.ok([...matched[0].displayTitle].length <= QUICK_QA_HISTORY_DETAIL_CHARS + 1);
});

test('a damaged Quick Q&A record leaves valid history readable and storage untouched', async () => {
  const storage = createMemoryStorage();
  const controller = createTestController({ storage });
  const prefix = 'maka.quick-history.baka-1.';
  const good = { id: 'good', updatedAt: 1, turns: [{ question: 'Q', answer: 'A' }] };
  await storage.setItem(prefix + good.id, JSON.stringify(good));
  for (const bad of [
    '{truncated-json',
    JSON.stringify({ ...good, id: 'bad', turns: [] }),
    JSON.stringify({ ...good, id: 'bad', turns: [...good.turns, null] }),
    JSON.stringify({ ...good, id: 'bad', turns: [{ ...good.turns[0], quote: {} }] }),
    JSON.stringify(good),
  ]) {
    await storage.setItem(prefix + 'bad', bad);
    const before = new Map(storage.map);
    assert.deepEqual(await controller.list(), [good]);
    assert.deepEqual(storage.map, before);
  }
  storage.getItem = async () => {
    throw new Error('storage unavailable');
  };
  await assert.rejects(controller.list(), /storage unavailable/);
});
