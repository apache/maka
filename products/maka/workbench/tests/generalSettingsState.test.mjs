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
import { existsSync } from 'node:fs';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const cleanupHandlers = [];
globalThis.__makaTestNsh = {
  signal(initial) {
    let value = initial;
    const read = () => value;
    read.set = (next) => {
      value = next;
    };
    read.update = (fn) => {
      value = fn(value);
    };
    return read;
  },
  batch(fn) {
    return fn();
  },
  cleanup(fn) {
    cleanupHandlers.push(fn);
  },
  effect(fn) {
    fn();
  },
  untracked(fn) {
    return fn();
  },
  openUrl() {
    return Promise.resolve();
  },
};

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === 'nsh') {
      return { url: 'maka-test:///nsh', shortCircuit: true };
    }
    if (specifier === 'maka/host') {
      return { url: 'maka-test:///maka-host', shortCircuit: true };
    }
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
      try {
        return nextResolve(specifier, context);
      } catch {
        const base = new URL(specifier, context.parentURL);
        if (specifier.endsWith('.js')) {
          const tsPath = fileURLToPath(base).replace(/\.js$/, '.ts');
          if (existsSync(tsPath)) {
            return { url: pathToFileURL(tsPath).href, shortCircuit: true };
          }
        } else {
          const tsPath = `${fileURLToPath(base)}.ts`;
          if (existsSync(tsPath)) {
            return { url: pathToFileURL(tsPath).href, shortCircuit: true };
          }
        }
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === 'maka-test:///nsh') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaTestNsh; export const { signal, batch, cleanup, effect, untracked, openUrl } = api;',
      };
    }
    if (url === 'maka-test:///maka-host') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = { systemLocale: "en" };',
      };
    }
    return nextLoad(url, context);
  },
});

const { createGeneralSettings } = await import('../app/generalSettingsState.ts');
const { createDecisionModelSettings } = await import('../app/decisionModelSettingsState.ts');
const { promptTemplates } = await import('../app/promptTemplates.ts');

function drainCleanups() {
  while (cleanupHandlers.length > 0) {
    const fn = cleanupHandlers.pop();
    fn();
  }
}

function resetLocaleState() {
  const localeState = globalThis[Symbol.for('maka.workbench.i18n')];
  if (localeState) {
    localeState.observedRevision = -1;
    localeState.currentLocale.set('en');
  }
  const promptTemplatesState = globalThis[Symbol.for('maka.prompt-templates')];
  if (promptTemplatesState) {
    promptTemplatesState.revision = null;
    promptTemplatesState.templates.set([]);
  }
}

function makePreferences(overrides = {}) {
  return {
    revision: 1,
    language: 'auto',
    resolvedLanguage: 'en',
    personalization: { displayName: 'Ada', avatar: null },
    memory: { enabled: true, agentReadEnabled: false },
    workspaceInstructions: { enabled: true },
    predictions: {
      enabled: true,
      ordinarySessionsOnly: false,
      liveSamplePercent: 100,
      catchUpSamplePercent: 100,
      prompt: null,
    },
    compactionPrompt: null,
    shell: { preference: 'auto', executable: '', titles: true },
    decisions: { recommendTools: true, recommendSkills: true },
    promptTemplates: [],
    ...overrides,
  };
}

function makeOperations() {
  const error = globalThis.__makaTestNsh.signal('');
  const notice = globalThis.__makaTestNsh.signal('');
  const busy = globalThis.__makaTestNsh.signal(false);
  const pendingKnown = globalThis.__makaTestNsh.signal(true);
  const pending = globalThis.__makaTestNsh.signal([]);
  return {
    error,
    notice,
    busy,
    pendingKnown,
    pending,
    report(reason) {
      error.set(String(reason));
    },
    run(fn) {
      return fn();
    },
    mutate() {
      return Promise.resolve({ kind: 'committed', revision: 1 });
    },
  };
}

function makeStream() {
  const queue = [];
  const waiters = [];
  let closed = false;
  let closeCount = 0;

  return {
    get closeCount() {
      return closeCount;
    },
    push(value) {
      if (waiters.length > 0) {
        waiters.shift().resolve(value);
      } else {
        queue.push({ kind: 'value', value });
      }
    },
    fail(error) {
      if (waiters.length > 0) {
        waiters.shift().reject(error);
      } else {
        queue.push({ kind: 'error', error });
      }
    },
    end() {
      this.push(null);
    },
    next() {
      if (queue.length > 0) {
        const item = queue.shift();
        return item.kind === 'error' ? Promise.reject(item.error) : Promise.resolve(item.value);
      }
      if (closed) return Promise.resolve(null);
      return new Promise((resolve, reject) => {
        waiters.push({ resolve, reject });
      });
    },
    async close() {
      closeCount += 1;
      closed = true;
      while (waiters.length > 0) {
        waiters.shift().resolve(null);
      }
    },
  };
}

async function flushMicrotasks(turns = 8) {
  for (let i = 0; i < turns; i += 1) {
    await Promise.resolve();
  }
}

test('watchAssistantPreferences hot-syncs language, facts, and decisionModel policy while ignoring stale revisions', async () => {
  resetLocaleState();
  const stream = makeStream();
  const locales = [];
  const host = {
    async query(service, method) {
      if (service === 'settings' && method === 'assistantPreferences') {
        return makePreferences({ revision: 1 });
      }
      throw new Error(`unexpected query ${service}.${method}`);
    },
    async subscribe(service, method) {
      assert.equal(service, 'settings');
      assert.equal(method, 'watchAssistantPreferences');
      return stream;
    },
    async hasService() {
      return true;
    },
  };

  const operations = makeOperations();
  const decisionModel = createDecisionModelSettings(host, operations, () => true);
  const general = createGeneralSettings(
    host,
    operations,
    () => true,
    undefined,
    (locale) => locales.push(locale),
    (observed) => decisionModel.observePreferences(observed),
  );

  const templateV2 = {
    id: 'tpl-1',
    name: 'review',
    title: 'Code review',
    content: 'Review carefully.',
    updatedAt: 100,
  };
  const templateV3 = {
    id: 'tpl-2',
    name: 'summary',
    title: 'Summary',
    content: 'Summarize briefly.',
    updatedAt: 200,
  };
  const initPromise = general.initializeLanguage();
  stream.push(
    makePreferences({
      revision: 2,
      language: 'zh-CN',
      resolvedLanguage: 'zh-CN',
      decisions: { recommendTools: false, recommendSkills: true },
      promptTemplates: [templateV2],
    }),
  );
  await initPromise;

  assert.equal(locales.at(-1), 'zh-CN');
  assert.deepEqual(decisionModel.policy(), { recommendTools: false, recommendSkills: true });
  assert.deepEqual(promptTemplates.templates(), [templateV2]);

  // Activate General page and observe a newer revision.
  general.activate();
  await flushMicrotasks();
  stream.push(
    makePreferences({
      revision: 3,
      language: 'ja',
      resolvedLanguage: 'ja',
      personalization: { displayName: 'Grace', avatar: 'blue' },
      decisions: { recommendTools: false, recommendSkills: false },
      promptTemplates: [templateV2, templateV3],
    }),
  );
  await flushMicrotasks();

  assert.equal(locales.at(-1), 'ja');
  assert.equal(general.facts()?.revision, 3);
  assert.equal(general.facts()?.personalization.displayName, 'Grace');
  assert.deepEqual(general.facts()?.promptTemplates, [templateV2, templateV3]);
  assert.deepEqual(promptTemplates.templates(), [templateV2, templateV3]);
  assert.deepEqual(decisionModel.policy(), { recommendTools: false, recommendSkills: false });

  // Stale revision must be ignored by general.facts, promptTemplates, and decisionModel.policy.
  stream.push(
    makePreferences({
      revision: 1,
      language: 'en',
      resolvedLanguage: 'en',
      personalization: { displayName: 'Stale', avatar: null },
      decisions: { recommendTools: true, recommendSkills: true },
      promptTemplates: [],
    }),
  );
  await flushMicrotasks();

  assert.equal(general.facts()?.revision, 3);
  assert.equal(general.facts()?.personalization.displayName, 'Grace');
  assert.deepEqual(promptTemplates.templates(), [templateV2, templateV3]);
  assert.deepEqual(decisionModel.policy(), { recommendTools: false, recommendSkills: false });

  drainCleanups();
  await flushMicrotasks();
  assert.equal(stream.closeCount >= 1, true);
});

test('watch updates preserve open editor drafts and refresh when editor closes', async () => {
  resetLocaleState();
  const stream = makeStream();
  let queryCount = 0;
  let serverPreferences = makePreferences({
    revision: 1,
    personalization: { displayName: 'Initial', avatar: null },
  });
  const host = {
    async query(service, method) {
      if (service === 'settings' && method === 'assistantPreferences') {
        queryCount += 1;
        return serverPreferences;
      }
      throw new Error(`unexpected query ${service}.${method}`);
    },
    async subscribe() {
      return stream;
    },
  };

  const general = createGeneralSettings(host, makeOperations(), () => true);
  general.activate();
  const initPromise = general.initializeLanguage();
  stream.push(serverPreferences);
  await initPromise;
  await flushMicrotasks();

  assert.equal(general.facts()?.personalization.displayName, 'Initial');

  // Open personalization editor and edit draft locally.
  general.open({ request: general.action(), kind: 'personalization' });
  general.editName(general.action(), 'Unsaved Draft');
  assert.equal(general.editor()?.kind, 'personalization');
  assert.equal(general.editor()?.displayName, 'Unsaved Draft');

  // Agent updates preferences while editor is open: facts must NOT clobber draft.
  serverPreferences = makePreferences({
    revision: 2,
    personalization: { displayName: 'Agent Updated', avatar: 'rose' },
  });
  stream.push(serverPreferences);
  await flushMicrotasks();

  assert.equal(general.editor()?.kind, 'personalization');
  assert.equal(general.editor()?.displayName, 'Unsaved Draft');
  assert.equal(general.facts()?.revision, 1);

  // Closing the editor triggers a fresh load() that syncs revision 2.
  const queriesBeforeClose = queryCount;
  general.cancel(general.action());
  await flushMicrotasks();

  assert.equal(general.editor(), null);
  assert.equal(queryCount, queriesBeforeClose + 1);
  assert.equal(general.facts()?.revision, 2);
  assert.equal(general.facts()?.personalization.displayName, 'Agent Updated');

  drainCleanups();
  await flushMicrotasks();
});

test('empty stream close before initial frame falls back to assistantPreferences query and propagates fallback errors', async () => {
  resetLocaleState();
  let fallbackCalls = 0;
  const host = {
    async query(service, method) {
      if (service === 'settings' && method === 'assistantPreferences') {
        fallbackCalls += 1;
        return makePreferences({ revision: 5, language: 'fr', resolvedLanguage: 'fr' });
      }
      throw new Error(`unexpected query ${service}.${method}`);
    },
    async subscribe() {
      const stream = makeStream();
      stream.end();
      return stream;
    },
  };

  const locales = [];
  const general = createGeneralSettings(
    host,
    makeOperations(),
    () => true,
    undefined,
    (locale) => locales.push(locale),
  );
  await general.initializeLanguage();

  assert.equal(fallbackCalls, 1);
  assert.equal(locales.at(-1), 'fr');
  drainCleanups();
  await flushMicrotasks();

  // If fallback also fails, initializeLanguage must reject rather than resolve uninitialized.
  resetLocaleState();
  const failingHost = {
    async query() {
      throw new Error('host offline');
    },
    async subscribe() {
      const stream = makeStream();
      stream.end();
      return stream;
    },
  };
  const generalFailing = createGeneralSettings(failingHost, makeOperations(), () => true);
  await assert.rejects(() => generalFailing.initializeLanguage(), /host offline/);
  drainCleanups();
  await flushMicrotasks();
});

test('short-lived connections after initial snapshot apply exponential backoff and reset after stability or incremental frame', async () => {
  resetLocaleState();
  const realSetTimeout = globalThis.setTimeout;
  const realClearTimeout = globalThis.clearTimeout;
  const realDateNow = Date.now;

  let now = 10_000;
  const scheduled = [];
  let nextTimerId = 1;
  Date.now = () => now;
  globalThis.setTimeout = (fn, delay) => {
    const id = nextTimerId++;
    scheduled.push({ id, fn, delay, cleared: false });
    return id;
  };
  globalThis.clearTimeout = (id) => {
    const entry = scheduled.find((item) => item.id === id);
    if (entry) entry.cleared = true;
  };

  try {
    let connectIndex = 0;
    const streams = [];
    const host = {
      async query() {
        return makePreferences({ revision: 1 });
      },
      async subscribe() {
        connectIndex += 1;
        const stream = makeStream();
        streams.push(stream);
        return stream;
      },
    };

    const general = createGeneralSettings(host, makeOperations(), () => true);
    const initPromise = general.initializeLanguage();
    await flushMicrotasks();
    assert.equal(connectIndex, 1);

    // Attempt 1: sends initial snapshot (frame 1) then drops 10ms later -> backoff 250ms.
    streams[0].push(makePreferences({ revision: 1 }));
    await initPromise;
    now += 10;
    streams[0].end();
    await flushMicrotasks();

    assert.equal(scheduled.length, 1);
    assert.equal(scheduled[0].delay, 250);

    // Attempt 2: sends initial snapshot (frame 1) then drops 10ms later -> backoff must double to 500ms!
    now += 250;
    scheduled[0].fn();
    await flushMicrotasks();
    assert.equal(connectIndex, 2);
    streams[1].push(makePreferences({ revision: 1 }));
    await flushMicrotasks();
    now += 10;
    streams[1].end();
    await flushMicrotasks();

    assert.equal(scheduled.length, 2);
    assert.equal(scheduled[1].delay, 500);

    // Attempt 3: sends frame 1 + incremental frame 2 -> resets backoff to 250ms!
    now += 500;
    scheduled[1].fn();
    await flushMicrotasks();
    assert.equal(connectIndex, 3);
    streams[2].push(makePreferences({ revision: 1 }));
    await flushMicrotasks();
    streams[2].push(makePreferences({ revision: 2 }));
    await flushMicrotasks();
    now += 10;
    streams[2].end();
    await flushMicrotasks();

    assert.equal(scheduled.length, 3);
    assert.equal(scheduled[2].delay, 250);

    // Attempt 4: short drop again -> doubles to 500ms, then Attempt 5 stays healthy >= 5000ms -> resets to 250ms.
    now += 250;
    scheduled[2].fn();
    await flushMicrotasks();
    streams[3].push(makePreferences({ revision: 2 }));
    await flushMicrotasks();
    now += 10;
    streams[3].end();
    await flushMicrotasks();
    assert.equal(scheduled.length, 4);
    assert.equal(scheduled[3].delay, 500);

    now += 500;
    scheduled[3].fn();
    await flushMicrotasks();
    streams[4].push(makePreferences({ revision: 2 }));
    await flushMicrotasks();
    now += 5_500;
    streams[4].end();
    await flushMicrotasks();
    assert.equal(scheduled.length, 5);
    assert.equal(scheduled[4].delay, 250);

    // Cleanup cancels pending reconnect timer and prevents further reconnects.
    drainCleanups();
    await flushMicrotasks();
    assert.equal(scheduled[4].cleared, true);
  } finally {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    Date.now = realDateNow;
    drainCleanups();
  }
});
