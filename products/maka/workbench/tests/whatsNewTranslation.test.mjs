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
import { summarizeReleaseNotes } from '../app/whatsNewCore.ts';
import {
  buildWhatsNewCacheKey,
  buildWhatsNewTranslationSystemPrompt,
  createWhatsNewTranslationCache,
  createWhatsNewTranslator,
  extractSampleOutputText,
  hashWhatsNewNotes,
  isChineseDominantNotes,
  resolveWhatsNewTargetLocale,
  sanitizeTranslatedReleaseNotes,
  shouldTranslateWhatsNewNotes,
  utf8ByteLength,
  WHATS_NEW_TRANSLATION_MAX_INPUT_CHARS,
  WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS,
  WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES,
} from '../app/whatsNewTranslationCore.ts';

function makeSignal(initial) {
  let value = initial;
  const sig = () => value;
  sig.set = (next) => {
    value = next;
  };
  return sig;
}

function makeMemoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  const reads = [];
  const writes = [];
  return {
    map,
    reads,
    writes,
    async getItem(key) {
      reads.push(key);
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      writes.push({ key, value });
      map.set(key, value);
    },
  };
}

function successReply(text, finishReason = 'stop') {
  return {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: {
          kind: 'success',
          value: {
            modelId: 'test-model',
            text,
            finishReason,
            usage: {},
            durationMs: 42,
          },
        },
      },
    },
  };
}

function failureReply(diagnostic = 'agent_sample_model_unavailable') {
  return {
    receipt: {
      kind: 'recorded',
      outcome: {
        kind: 'returned',
        result: {
          kind: 'failed',
          diagnostic,
        },
      },
    },
  };
}

function createDeferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('resolveWhatsNewTargetLocale maps Chinese locales only and returns null for all non-Chinese UI locales', () => {
  assert.equal(resolveWhatsNewTargetLocale('zh-CN'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hans'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hans-CN'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hans-HK'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh-SG'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh'), 'zh-Hans');
  assert.equal(resolveWhatsNewTargetLocale('zh_CN.UTF-8'), 'zh-Hans');

  assert.equal(resolveWhatsNewTargetLocale('zh-TW'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh-HK'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh-MO'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hant'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hant-TW'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh-Hant-HK'), 'zh-Hant');
  assert.equal(resolveWhatsNewTargetLocale('zh_TW'), 'zh-Hant');

  for (const locale of [
    'en',
    'en-US',
    'en-GB',
    'ja',
    'ja-JP',
    'ko',
    'ko-KR',
    'de',
    'fr',
    'es',
    'pt-BR',
    'ru',
    'it',
    '',
    '   ',
    null,
    undefined,
    'not_a_real_locale_tag_12345678901234567890',
  ]) {
    assert.equal(resolveWhatsNewTargetLocale(locale), null, `expected null for ${String(locale)}`);
  }
});

test('isChineseDominantNotes and shouldTranslateWhatsNewNotes distinguish English vs Chinese notes accurately', () => {
  const englishNotes = [
    "## What's Changed",
    '- feat(workbench): add PDF preview and search (#8091)',
    '- fix: improve 简体中文 font fallback on macOS (#8093) by @alice',
    'Full Changelog: https://github.com/apache/maka/compare/v0.3.0...v0.4.0',
  ].join('\n');

  assert.equal(isChineseDominantNotes(englishNotes), false);
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'zh-CN'), 'zh-Hans');
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'zh-HK'), 'zh-Hant');
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'en'), null);
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'ja'), null);
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'ko'), null);
  assert.equal(shouldTranslateWhatsNewNotes(englishNotes, 'de'), null);

  const chineseWithAcronyms = [
    '## 更新亮点',
    '- 新增 PDF 预览与 TypeScript / Markdown 渲染优化 (#8091)',
    '- 修复 macOS 下窗口焦点丢失问题 (#8093)',
    '```ts',
    'const sample = "english code should not trigger translation";',
    '```',
  ].join('\n');

  assert.equal(isChineseDominantNotes(chineseWithAcronyms), true);
  assert.equal(shouldTranslateWhatsNewNotes(chineseWithAcronyms, 'zh-CN'), null);
  assert.equal(shouldTranslateWhatsNewNotes('优化启动速度', 'zh-CN'), null);

  // Empty, URL-only, or oversized notes skip translation.
  assert.equal(shouldTranslateWhatsNewNotes('', 'zh-CN'), null);
  assert.equal(shouldTranslateWhatsNewNotes('   \n  ', 'zh-CN'), null);
  assert.equal(
    shouldTranslateWhatsNewNotes('https://github.com/apache/maka/releases/tag/v0.4.0', 'zh-CN'),
    null,
  );
  assert.equal(
    shouldTranslateWhatsNewNotes('a'.repeat(WHATS_NEW_TRANSLATION_MAX_INPUT_CHARS + 1), 'zh-CN'),
    null,
  );
});

test('hashWhatsNewNotes and buildWhatsNewCacheKey normalize line endings and separate version/locale/content', () => {
  assert.equal(hashWhatsNewNotes('line1\r\nline2'), hashWhatsNewNotes('  line1\nline2  '));
  const a = buildWhatsNewCacheKey('0.4.0', 'zh-Hans', '- Added PDF preview');
  const b = buildWhatsNewCacheKey('0.4.0', 'zh-Hant', '- Added PDF preview');
  const c = buildWhatsNewCacheKey('0.4.1', 'zh-Hans', '- Added PDF preview');
  const d = buildWhatsNewCacheKey('0.4.0', 'zh-Hans', '- Added PDF preview v2');
  assert.notEqual(a.key, b.key);
  assert.notEqual(a.key, c.key);
  assert.notEqual(a.key, d.key);
});

test('prompt builder, output sanitizer, and receipt extractor handle expected formats cleanly', () => {
  const hansPrompt = buildWhatsNewTranslationSystemPrompt('zh-Hans');
  const hantPrompt = buildWhatsNewTranslationSystemPrompt('zh-Hant');
  assert.match(hansPrompt, /简体中文/);
  assert.match(hansPrompt, /#8093/);
  assert.match(hantPrompt, /繁體中文/);

  assert.equal(
    sanitizeTranslatedReleaseNotes('```markdown\n- 新增 PDF 预览\n```', '- Added PDF preview'),
    '- 新增 PDF 预览',
  );
  assert.equal(
    sanitizeTranslatedReleaseNotes('```sh\necho hi\n```', '```sh\necho hi\n```'),
    '```sh\necho hi\n```',
  );
  assert.equal(sanitizeTranslatedReleaseNotes('   ', '- Added PDF preview'), null);

  assert.equal(extractSampleOutputText(successReply('- 新增功能')), '- 新增功能');
  assert.equal(extractSampleOutputText(failureReply('agent_sample_model_unavailable')), null);
});

test('createWhatsNewTranslationCache enforces 5-entry LRU bound, persists across restarts, and tolerates corrupt storage', async () => {
  const storage = makeMemoryStorage();
  let clock = 1000;
  const cache = createWhatsNewTranslationCache({
    storage,
    maxEntries: 5,
    now: () => ++clock,
  });

  await cache.hydrate();
  for (let i = 1; i <= 5; i += 1) {
    cache.set({
      key: `0.${i}.0::zh-Hans::h${i}`,
      version: `0.${i}.0`,
      locale: 'zh-Hans',
      contentHash: `h${i}`,
      translated: `版本 ${i}`,
    });
  }
  assert.equal(cache.size(), 5);

  // Touch entry 1 so entry 2 becomes the least recently used.
  assert.equal(cache.get('0.1.0::zh-Hans::h1'), '版本 1');

  cache.set({
    key: '0.6.0::zh-Hans::h6',
    version: '0.6.0',
    locale: 'zh-Hans',
    contentHash: 'h6',
    translated: '版本 6',
  });
  await cache.flush();

  assert.equal(cache.size(), 5);
  assert.equal(cache.peek('0.1.0::zh-Hans::h1'), '版本 1');
  assert.equal(cache.peek('0.2.0::zh-Hans::h2'), null);
  assert.equal(cache.peek('0.6.0::zh-Hans::h6'), '版本 6');

  // Fresh cache instance restores persisted entries across restarts.
  const restored = createWhatsNewTranslationCache({ storage, maxEntries: 5 });
  await restored.hydrate();
  assert.equal(restored.size(), 5);
  assert.equal(restored.peek('0.1.0::zh-Hans::h1'), '版本 1');
  assert.equal(restored.peek('0.6.0::zh-Hans::h6'), '版本 6');
  assert.equal(restored.peek('0.2.0::zh-Hans::h2'), null);

  // Corrupt JSON does not throw.
  const brokenStorage = makeMemoryStorage({
    'maka.whatsNew.translations.v1': '{not-valid-json',
  });
  const brokenCache = createWhatsNewTranslationCache({ storage: brokenStorage });
  await brokenCache.hydrate();
  assert.equal(brokenCache.size(), 0);
});

test('translator triggers on-demand only for Chinese UI, caches across restarts, and feeds card highlights', async () => {
  const storage = makeMemoryStorage();
  const sampleCalls = [];
  const notes = '## Highlights\n- Added PDF preview (#8091)\n- Faster startup on macOS (#8093)';
  const translatedZh = '## 更新亮点\n- 新增 PDF 预览 (#8091)\n- 提升 macOS 启动速度 (#8093)';

  const beginSample = async (input) => {
    sampleCalls.push(input);
    let step = 0;
    return {
      async next() {
        step += 1;
        if (step === 1) return { kind: 'progress', value: { text: '## 更新亮点\n' } };
        if (step === 2)
          return { kind: 'finished', reply: successReply(translatedZh), cleanupError: null };
        return null;
      },
      cancel() {},
    };
  };

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample,
  });

  // 1. Not visible -> zero model calls.
  await translator.sync({ visible: false, version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(sampleCalls.length, 0);

  // 2. Non-Chinese UI -> zero model calls, shows English original.
  for (const locale of ['en', 'ja', 'ko', 'de']) {
    await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: locale });
    const view = translator.resolveView({ version: '0.4.0', notes, uiLocale: locale });
    assert.equal(view.displayNotes, notes);
    assert.equal(view.isTranslated, false);
    assert.equal(view.translating, false);
  }
  assert.equal(sampleCalls.length, 0);

  // 3. Chinese UI & visible -> translates once with thinkingLevel='least' and no sessionId.
  const result = await translator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(result, translatedZh);
  assert.equal(sampleCalls.length, 1);
  assert.equal(sampleCalls[0].thinkingLevel, 'least');
  assert.equal('sessionId' in sampleCalls[0], false);

  const view = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(view.displayNotes, translatedZh);
  assert.equal(view.isTranslated, true);
  assert.equal(view.showingOriginal, false);
  assert.equal(view.translating, false);
  assert.deepEqual(summarizeReleaseNotes(view.displayNotes, 2), [
    '新增 PDF 预览 (#8091)',
    '提升 macOS 启动速度 (#8093)',
  ]);

  await translator.cache.flush();

  // 4. Fresh translator after app restart hits persisted cache with zero model calls.
  let restartCalls = 0;
  const restarted = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      restartCalls += 1;
      throw new Error('should not call model on cache hit');
    },
  });
  const cachedResult = await restarted.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(cachedResult, translatedZh);
  assert.equal(restartCalls, 0);
  assert.equal(
    restarted.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
    translatedZh,
  );
});

test('translator deduplicates concurrent requests (Single-Flight) for the same version/locale/content', async () => {
  const storage = makeMemoryStorage();
  const started = createDeferred();
  const gate = createDeferred();
  let calls = 0;
  const notes = '- Improved workspace indexing (#8095)';
  const translated = '- 优化了工作区索引性能 (#8095)';

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      calls += 1;
      started.resolve();
      return {
        async next() {
          await gate.promise;
          return { kind: 'finished', reply: successReply(translated), cleanupError: null };
        },
        cancel() {},
      };
    },
  });

  try {
    const p1 = translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' });
    const p2 = translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' });
    await started.promise;

    // While in flight: displays English original + translating=true.
    const pendingView = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
    assert.equal(pendingView.displayNotes, notes);
    assert.equal(pendingView.translating, true);
    assert.equal(pendingView.isTranslated, false);

    gate.resolve();
    const [r1, r2] = await Promise.all([p1, p2]);
    assert.equal(calls, 1);
    assert.equal(r1, translated);
    assert.equal(r2, translated);
    assert.equal(
      translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
      translated,
    );
  } finally {
    translator.cancel();
  }
});

test('translator cancels stale flight and prevents cross-talk when version or locale switches', async () => {
  const storage = makeMemoryStorage();
  const gate1 = createDeferred();
  const gate2 = createDeferred();
  const cancelled = [];
  let callIndex = 0;

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      const idx = ++callIndex;
      const gate = idx === 1 ? gate1 : gate2;
      const text = idx === 1 ? '- 旧版本翻译' : '- 新版本繁體翻譯';
      return {
        async next() {
          await gate.promise;
          return { kind: 'finished', reply: successReply(text), cleanupError: null };
        },
        cancel() {
          cancelled.push(idx);
        },
      };
    },
  });

  const notesV1 = '- First release note';
  const notesV2 = '- Second release note';

  const p1 = translator.sync({
    visible: true,
    version: '0.4.0',
    notes: notesV1,
    uiLocale: 'zh-CN',
  });
  // Yield microtasks so beginSample(1) is entered.
  await new Promise((r) => setTimeout(r, 10));

  // Switch to v2 + zh-TW before v1 finishes.
  const p2 = translator.sync({
    visible: true,
    version: '0.5.0',
    notes: notesV2,
    uiLocale: 'zh-TW',
  });
  await new Promise((r) => setTimeout(r, 10));

  assert.deepEqual(cancelled, [1]);

  // Late v1 completion must be ignored and never cached or shown.
  gate1.resolve();
  assert.equal(await p1, null);
  assert.equal(
    translator.resolveView({ version: '0.4.0', notes: notesV1, uiLocale: 'zh-CN' }).isTranslated,
    false,
  );

  // v2 completes cleanly.
  gate2.resolve();
  assert.equal(await p2, '- 新版本繁體翻譯');
  assert.equal(
    translator.resolveView({ version: '0.5.0', notes: notesV2, uiLocale: 'zh-TW' }).displayNotes,
    '- 新版本繁體翻譯',
  );
});

test('translator silently degrades to English on model error or timeout and does not retry-loop', async () => {
  const storage = makeMemoryStorage();
  const notes = '- Added offline mode';
  let errorCalls = 0;

  const failingTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      errorCalls += 1;
      return {
        async next() {
          return {
            kind: 'finished',
            reply: failureReply('agent_sample_model_unavailable'),
            cleanupError: null,
          };
        },
        cancel() {},
      };
    },
  });

  const first = await failingTranslator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(first, null);
  // Repeated sync for the same failed key must not hammer beginSample.
  const second = await failingTranslator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(second, null);
  assert.equal(errorCalls, 1);

  const view = failingTranslator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(view.displayNotes, notes);
  assert.equal(view.isTranslated, false);
  assert.equal(view.translating, false);

  // Timeout cancels hung mutation and falls back quietly to English.
  let timedOutCancelCount = 0;
  const timeoutTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: makeMemoryStorage(),
    timeoutMs: 25,
    beginSample: async () => ({
      next: () => new Promise(() => {}),
      cancel() {
        timedOutCancelCount += 1;
      },
    }),
  });

  const timedOutResult = await timeoutTranslator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(timedOutResult, null);
  assert.ok(timedOutCancelCount >= 1);
  const timeoutView = timeoutTranslator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(timeoutView.displayNotes, notes);
  assert.equal(timeoutView.translating, false);
});

test('translator supports toggling between original English and translated Chinese and resets on version/locale change', async () => {
  const storage = makeMemoryStorage();
  const notes = '- Fixed dark mode contrast (#8096)';
  const zhHans = '- 修复了深色模式对比度问题 (#8096)';
  const zhHant = '- 修復了深色模式對比度問題 (#8096)';

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async (input) => ({
      async next() {
        const text = input.system.includes('繁體中文') ? zhHant : zhHans;
        return { kind: 'finished', reply: successReply(text), cleanupError: null };
      },
      cancel() {},
    }),
  });

  await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(
    translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
    zhHans,
  );

  // Toggle to original English.
  translator.toggleOriginal({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  let view = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(view.showingOriginal, true);
  assert.equal(view.displayNotes, notes);

  // Toggle back to Chinese translation.
  translator.toggleOriginal({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  view = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(view.showingOriginal, false);
  assert.equal(view.displayNotes, zhHans);

  // Toggle to original, then switch to zh-TW -> resets showingOriginal to false for new locale.
  translator.toggleOriginal({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(
    translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).showingOriginal,
    true,
  );
  await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-TW' });
  view = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-TW' });
  assert.equal(view.showingOriginal, false);
  assert.equal(view.displayNotes, zhHant);
});

test('P1-1: cancelled old flight finally does not clear translatingKey set by a re-synced flight for the same key', async () => {
  const storage = makeMemoryStorage();
  const started1 = createDeferred();
  const started2 = createDeferred();
  const gate1 = createDeferred();
  const gate2 = createDeferred();
  let callIndex = 0;
  const notes = '- Improved streaming stability (#8101)';
  const translated = '- 优化了流式输出稳定性 (#8101)';

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      const idx = ++callIndex;
      if (idx === 1) {
        started1.resolve();
        return {
          async next() {
            await gate1.promise;
            return { kind: 'finished', reply: successReply('- 旧结果'), cleanupError: null };
          },
          cancel() {},
        };
      }
      started2.resolve();
      return {
        async next() {
          await gate2.promise;
          return { kind: 'finished', reply: successReply(translated), cleanupError: null };
        },
        cancel() {},
      };
    },
  });

  try {
    const p1 = translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' });
    await started1.promise;
    assert.equal(
      translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).translating,
      true,
    );

    // Cancel flight #1 and immediately re-sync the exact same key (flight #2)
    // before flight #1's async finally block runs.
    translator.cancel();
    const p2 = translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' });
    await started2.promise;
    gate1.resolve();
    await p1;

    // Flight #1's finally MUST NOT have cleared flight #2's translating indicator.
    const duringFlight2 = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
    assert.equal(duringFlight2.translating, true);
    assert.equal(duringFlight2.displayNotes, notes);

    gate2.resolve();
    assert.equal(await p2, translated);
    const afterFlight2 = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
    assert.equal(afterFlight2.translating, false);
    assert.equal(afterFlight2.displayNotes, translated);
  } finally {
    translator.cancel();
  }
});

test('P1-2: utf8ByteLength, per-entry char cap, and total byte budget enforce bounded LRU persistence', async () => {
  assert.equal(utf8ByteLength('abc'), 3);
  assert.equal(utf8ByteLength('é'), 2);
  assert.equal(utf8ByteLength('中文'), 6);
  assert.equal(utf8ByteLength('🚀'), 4);
  assert.equal(utf8ByteLength('Hello 中文 🚀'), Buffer.byteLength('Hello 中文 🚀', 'utf8'));

  // Per-entry output character cap rejects runaway model output.
  const tooLong = '中'.repeat(WHATS_NEW_TRANSLATION_MAX_OUTPUT_CHARS + 1);
  assert.equal(sanitizeTranslatedReleaseNotes(tooLong, '- Short note'), null);

  // Byte budget evicts oldest LRU entries even below maxEntries count (default 128 KiB).
  const storage = makeMemoryStorage();
  const cache = createWhatsNewTranslationCache({
    storage,
    maxEntries: 5,
    maxStorageBytes: WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES,
  });
  await cache.hydrate();

  // Each entry is ~18,000 CJK chars => ~54 KiB UTF-8; 3 entries exceed 128 KiB.
  const bigChunk = '更'.repeat(18_000);
  cache.set({
    key: '0.1.0::zh-Hans::h1',
    version: '0.1.0',
    locale: 'zh-Hans',
    contentHash: 'h1',
    translated: bigChunk,
  });
  cache.set({
    key: '0.2.0::zh-Hans::h2',
    version: '0.2.0',
    locale: 'zh-Hans',
    contentHash: 'h2',
    translated: bigChunk,
  });
  cache.set({
    key: '0.3.0::zh-Hans::h3',
    version: '0.3.0',
    locale: 'zh-Hans',
    contentHash: 'h3',
    translated: bigChunk,
  });
  await cache.flush();

  assert.equal(cache.size(), 2);
  assert.equal(cache.peek('0.1.0::zh-Hans::h1'), null);
  assert.equal(cache.peek('0.2.0::zh-Hans::h2'), bigChunk);
  assert.equal(cache.peek('0.3.0::zh-Hans::h3'), bigChunk);

  const lastWrite = storage.writes[storage.writes.length - 1];
  assert.ok(lastWrite);
  assert.ok(utf8ByteLength(lastWrite.value) <= WHATS_NEW_TRANSLATION_MAX_STORAGE_BYTES);

  // Hydrating a bloated/oversized persisted payload trims to maxOutputChars and byte budget.
  const bloatedPayload = JSON.stringify({
    v: 1,
    entries: [
      {
        key: '0.0.1::zh-Hans::oversized',
        version: '0.0.1',
        locale: 'zh-Hans',
        contentHash: 'oversized',
        translated: tooLong,
        updatedAt: 1,
      },
      {
        key: '0.1.0::zh-Hans::a',
        version: '0.1.0',
        locale: 'zh-Hans',
        contentHash: 'a',
        translated: '甲'.repeat(200),
        updatedAt: 2,
      },
      {
        key: '0.2.0::zh-Hans::b',
        version: '0.2.0',
        locale: 'zh-Hans',
        contentHash: 'b',
        translated: '乙'.repeat(200),
        updatedAt: 3,
      },
    ],
  });
  const constrainedStorage = makeMemoryStorage({
    'maka.whatsNew.translations.v1': bloatedPayload,
  });
  const constrainedCache = createWhatsNewTranslationCache({
    storage: constrainedStorage,
    maxEntries: 5,
    maxStorageBytes: 900,
  });
  await constrainedCache.hydrate();
  assert.equal(constrainedCache.peek('0.0.1::zh-Hans::oversized'), null);
  assert.equal(constrainedCache.peek('0.1.0::zh-Hans::a'), null);
  assert.equal(constrainedCache.peek('0.2.0::zh-Hans::b'), '乙'.repeat(200));

  // Translator refuses to cache an oversized model response and falls back to English.
  const overflowStorage = makeMemoryStorage();
  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: overflowStorage,
    maxOutputChars: 20,
    beginSample: async () => ({
      async next() {
        return {
          kind: 'finished',
          reply: successReply('这是一段超过单条长度上限的译文内容，应当被拒绝缓存'),
          cleanupError: null,
        };
      },
      cancel() {},
    }),
  });
  const res = await translator.sync({
    visible: true,
    version: '0.4.0',
    notes: '- Short English note',
    uiLocale: 'zh-CN',
  });
  assert.equal(res, null);
  assert.equal(overflowStorage.writes.length, 0);
});

test('P2-1: Chinese technical release notes with Conventional Commit prefixes, tech terms, and indented code fences skip translation', () => {
  const chineseTechNotes = [
    '## 更新日志',
    '- feat(workbench): 新增 TypeScript、WebSocket 与 OAuth2 增量认证支持 (#8102)',
    '  ```ts',
    '  export async function connectWebSocketClient(token: string) {',
    '    return new WebSocket("wss://example.com/ws?token=" + token);',
    '  }',
    '  ```',
    '- fix(auth): 修复 macOS 下 GraphQL 订阅重连异常 (#8103)',
  ].join('\n');

  assert.equal(isChineseDominantNotes(chineseTechNotes), true);
  assert.equal(shouldTranslateWhatsNewNotes(chineseTechNotes, 'zh-CN'), null);

  // English technical notes with Conventional Commit prefix and a Chinese term still translate.
  const englishWithChineseToken =
    '- fix(i18n): improve 简体中文 fallback rendering in WebSocket diagnostics (#8104)';
  assert.equal(isChineseDominantNotes(englishWithChineseToken), false);
  assert.equal(shouldTranslateWhatsNewNotes(englishWithChineseToken, 'zh-CN'), 'zh-Hans');
});

test('P2-2: truncated model output (finishReason === length) is rejected and not cached', async () => {
  assert.equal(extractSampleOutputText(successReply('- 被截断的译文', 'length')), null);

  const storage = makeMemoryStorage();
  const notes = '- Added full markdown viewer with search (#8105)';
  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => ({
      async next() {
        return {
          kind: 'finished',
          reply: successReply('- 新增支持搜索的完整', 'length'),
          cleanupError: null,
        };
      },
      cancel() {},
    }),
  });

  const result = await translator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(result, null);
  assert.equal(storage.writes.length, 0);
  const view = translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' });
  assert.equal(view.displayNotes, notes);
  assert.equal(view.isTranslated, false);
});

test("P2-3: clearFailed unlocks single retry for manual What's New open without breaking automatic no-retry guard", async () => {
  const storage = makeMemoryStorage();
  const notes = '- Added keyboard shortcut customization (#8106)';
  const translated = '- 新增快捷键自定义功能 (#8106)';
  let calls = 0;
  let shouldFail = true;

  const translator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage,
    beginSample: async () => {
      calls += 1;
      return {
        async next() {
          if (shouldFail) {
            return {
              kind: 'finished',
              reply: failureReply('agent_sample_model_unavailable'),
              cleanupError: null,
            };
          }
          return {
            kind: 'finished',
            reply: successReply(translated),
            cleanupError: null,
          };
        },
        cancel() {},
      };
    },
  });

  // Initial automatic attempt fails silently and locks the key.
  assert.equal(
    await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' }),
    null,
  );
  assert.equal(calls, 1);

  // Automatic re-sync does not retry.
  assert.equal(
    await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' }),
    null,
  );
  assert.equal(calls, 1);

  // Clearing an unrelated version does not unlock 0.4.0.
  translator.clearFailed('0.3.0');
  assert.equal(
    await translator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' }),
    null,
  );
  assert.equal(calls, 1);

  // User configures a model and clicks What's New manually -> clearFailed('0.4.0') unlocks retry.
  shouldFail = false;
  translator.clearFailed('0.4.0');
  const retried = await translator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  assert.equal(retried, translated);
  assert.equal(calls, 2);
  assert.equal(
    translator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
    translated,
  );
});

test('P2-5: non-Chinese UI performs zero storage reads/writes, empty output is not cached, and beginSample rejection or late resolve after cancel cleans up', async () => {
  // 1. Non-Chinese locales perform zero storage reads, zero writes, and zero sample calls.
  const nonZhStorage = makeMemoryStorage();
  let nonZhSampleCalls = 0;
  const nonZhTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: nonZhStorage,
    beginSample: async () => {
      nonZhSampleCalls += 1;
      throw new Error('must not be called');
    },
  });
  const notes = '- Improved performance (#8107)';
  for (const locale of ['en', 'en-US', 'ja', 'ko', 'de']) {
    await nonZhTranslator.sync({ visible: true, version: '0.4.0', notes, uiLocale: locale });
  }
  assert.equal(nonZhSampleCalls, 0);
  assert.equal(nonZhStorage.reads.length, 0);
  assert.equal(nonZhStorage.writes.length, 0);

  // 2. Empty / whitespace-only model output is not cached.
  const emptyStorage = makeMemoryStorage();
  const emptyTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: emptyStorage,
    beginSample: async () => ({
      async next() {
        return { kind: 'finished', reply: successReply('   \n  '), cleanupError: null };
      },
      cancel() {},
    }),
  });
  assert.equal(
    await emptyTranslator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' }),
    null,
  );
  assert.equal(emptyStorage.writes.length, 0);
  assert.equal(
    emptyTranslator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
    notes,
  );

  // 3. beginSample throwing rejects silently and falls back to English.
  const throwingTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: makeMemoryStorage(),
    beginSample: async () => {
      throw new Error('network offline');
    },
  });
  assert.equal(
    await throwingTranslator.sync({ visible: true, version: '0.4.0', notes, uiLocale: 'zh-CN' }),
    null,
  );
  assert.equal(
    throwingTranslator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).displayNotes,
    notes,
  );

  // 4. beginSample resolving AFTER cancel() still cancels the late-resolved mutation cleanly.
  const lateSample = createDeferred();
  const began = createDeferred();
  let lateCancelCount = 0;
  const lateTranslator = createWhatsNewTranslator({
    createSignal: makeSignal,
    storage: makeMemoryStorage(),
    beginSample: () => {
      began.resolve();
      return lateSample.promise;
    },
  });
  const pending = lateTranslator.sync({
    visible: true,
    version: '0.4.0',
    notes,
    uiLocale: 'zh-CN',
  });
  await began.promise;
  lateTranslator.cancel();
  assert.equal(await pending, null);

  lateSample.resolve({
    async next() {
      return { kind: 'finished', reply: successReply('- 迟到译文'), cleanupError: null };
    },
    cancel() {
      lateCancelCount += 1;
    },
  });
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(lateCancelCount, 1);
  assert.equal(
    lateTranslator.resolveView({ version: '0.4.0', notes, uiLocale: 'zh-CN' }).isTranslated,
    false,
  );
});
