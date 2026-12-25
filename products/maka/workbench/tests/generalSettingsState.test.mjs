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
import { drainCleanups } from './settingsTestHost.mjs';

const { createGeneralSettings } = await import('../app/generalSettingsState.ts');
const { createDecisionModelSettings } = await import('../app/decisionModelSettingsState.ts');

function resetGlobals() {
  const localeState = globalThis[Symbol.for('maka.workbench.i18n')];
  if (localeState) {
    localeState.observedRevisions.clear();
    localeState.currentLocale.set('en');
  }
  const templatesState = globalThis[Symbol.for('maka.prompt-templates')];
  if (templatesState) {
    templatesState.clear();
  }
}

function makePreferences(overrides = {}) {
  return {
    revision: 1,
    language: 'auto',
    resolvedLanguage: 'en',
    displayName: 'Ada',
    avatar: null,
    memory: { enabled: true, agentReadEnabled: false },
    workspaceInstructions: true,
    predictions: {
      enabled: true,
      ordinarySessionsOnly: false,
      liveSamplePercent: 100,
      catchUpSamplePercent: 100,
      prompt: null,
    },
    defaultPredictionPrompt: 'Default prediction',
    compactionPrompt: 'Default compaction',
    defaultCompactionPrompt: 'Default compaction',
    defaultSandboxMode: 'workspace_write',
    shell: { preference: 'auto', executable: '', titles: true },
    gitBashCandidates: [],
    decisions: { recommendTools: true, recommendSkills: true, computerRisk: false },
    promptTemplates: [],
    imageGeneration: { mode: 'auto' },
    imageGenerationChoices: [],
    imageGenerationResolved: null,
    botChoiceAutoExpire: 'off',
    ...overrides,
  };
}

function makeOperations() {
  const s = globalThis.__makaTestNsh.signal;
  const error = s('');
  return {
    error,
    notice: s(''),
    busy: s(false),
    pendingKnown: s(true),
    pending: s([]),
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
  return {
    push(value) {
      if (waiters.length > 0) waiters.shift().resolve(value);
      else queue.push({ kind: 'value', value });
    },
    fail(error) {
      if (waiters.length > 0) waiters.shift().reject(error);
      else queue.push({ kind: 'error', error });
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
      return new Promise((resolve, reject) => waiters.push({ resolve, reject }));
    },
    async close() {
      closed = true;
      while (waiters.length > 0) waiters.shift().resolve(null);
    },
  };
}

async function flush(turns = 8) {
  for (let i = 0; i < turns; i += 1) await Promise.resolve();
}

test('watch hot-syncs preferences, ignores stale revisions, and preserves open editor drafts', async () => {
  resetGlobals();
  const stream = makeStream();
  const locales = [];
  let latestQuery = makePreferences({ revision: 1 });
  const host = {
    async query(service, method) {
      if (service === 'settings' && method === 'assistantPreferences') return latestQuery;
      throw new Error(`unexpected query ${service}.${method}`);
    },
    async subscribe(service, method) {
      assert.equal(service, 'settings');
      assert.equal(method, 'watchAssistantPreferences');
      return stream;
    },
  };
  const decisionSettings = createDecisionModelSettings(host, makeOperations(), () => true);
  const general = createGeneralSettings(
    host,
    makeOperations(),
    () => true,
    undefined,
    (locale) => locales.push(locale),
    (prefs) => decisionSettings.observePreferences(prefs),
  );
  try {
    general.activate();
    const init = general.initializeLanguage();
    stream.push(makePreferences({ revision: 2, language: 'zh-CN', resolvedLanguage: 'zh-CN' }));
    await init;
    assert.equal(general.facts()?.revision, 2);
    assert.equal(locales.at(-1), 'zh-CN');

    // Stale revision is ignored.
    stream.push(makePreferences({ revision: 1, language: 'ja', resolvedLanguage: 'ja' }));
    await flush();
    assert.equal(general.facts()?.revision, 2);

    // Newer revision updates facts and decisionModelSettings together.
    stream.push(
      makePreferences({
        revision: 3,
        language: 'ja',
        resolvedLanguage: 'ja',
        decisions: { recommendTools: false, recommendSkills: true, computerRisk: false },
      }),
    );
    await flush();
    assert.equal(general.facts()?.revision, 3);
    assert.equal(locales.at(-1), 'ja');
    assert.equal(decisionSettings.policy().recommendTools, false);

    // Open editor draft stays intact across watch updates and refreshes once closed.
    general.open({ request: general.action(), kind: 'personalization' });
    general.editName(general.action(), 'Unsaved Draft');
    latestQuery = makePreferences({ revision: 4, displayName: 'Remote Update' });
    stream.push(latestQuery);
    await flush();
    assert.equal(general.editor()?.kind, 'personalization');
    assert.equal(general.editor()?.displayName, 'Unsaved Draft');
    assert.equal(general.facts()?.revision, 3);

    general.cancel(general.action());
    await flush();
    assert.equal(general.editor(), null);
    assert.equal(general.facts()?.revision, 4);
    assert.equal(general.facts()?.displayName, 'Remote Update');
  } finally {
    drainCleanups();
  }
});

test('non-transient watch errors fall back once and do not schedule retries', async () => {
  resetGlobals();
  let subscribeCalls = 0;
  let queryCalls = 0;
  const scheduled = [];
  const originalSetTimeout = globalThis.setTimeout;
  globalThis.setTimeout = (fn, delay) => {
    scheduled.push({ fn, delay });
    return scheduled.length;
  };
  try {
    const host = {
      async query() {
        queryCalls += 1;
        return makePreferences({ revision: 5, language: 'ja', resolvedLanguage: 'ja' });
      },
      async subscribe() {
        subscribeCalls += 1;
        throw new Error('unsupported method: watchAssistantPreferences');
      },
    };
    let observed = null;
    const general = createGeneralSettings(
      host,
      makeOperations(),
      () => true,
      undefined,
      undefined,
      (prefs) => {
        observed = prefs;
      },
    );
    await general.initializeLanguage();
    await flush();

    assert.equal(subscribeCalls, 1);
    assert.equal(queryCalls, 1);
    assert.equal(observed?.revision, 5);
    assert.equal(scheduled.length, 0);
  } finally {
    globalThis.setTimeout = originalSetTimeout;
    drainCleanups();
  }
});

test('transient watch disconnects back off and stop after consecutive retry cap', async () => {
  resetGlobals();
  const scheduled = [];
  const originalSetTimeout = globalThis.setTimeout;
  globalThis.setTimeout = (fn, delay) => {
    scheduled.push({ fn, delay });
    return scheduled.length;
  };
  let attempts = 0;
  try {
    const host = {
      async query() {
        return makePreferences({ revision: 1 });
      },
      async subscribe() {
        attempts += 1;
        const stream = makeStream();
        if (attempts === 1) {
          stream.push(makePreferences({ revision: 1 }));
          stream.fail(new Error('settings_observation_cancelled'));
        } else {
          stream.end();
        }
        return stream;
      },
    };
    const general = createGeneralSettings(host, makeOperations(), () => true);
    general.activate();
    await general.initializeLanguage();
    await flush();

    const delays = [];
    while (scheduled.length > 0 && delays.length < 10) {
      const next = scheduled.shift();
      delays.push(next.delay);
      next.fn();
      await flush();
    }

    assert.deepEqual(delays, [250, 500, 1000, 2000, 4000]);
    assert.equal(attempts, 6);
    assert.equal(scheduled.length, 0);
  } finally {
    globalThis.setTimeout = originalSetTimeout;
    drainCleanups();
  }
});

test('restorePredictions clears fallbackModel, marks dirty, and persists null', async () => {
  resetGlobals();
  try {
    const savedFallback = {
      connectionId: '11111111-1111-4111-8111-111111111111',
      modelId: 'gpt-4o-mini',
    };
    const prefs = makePreferences({
      revision: 2,
      predictions: {
        enabled: true,
        ordinarySessionsOnly: false,
        liveSamplePercent: 100,
        catchUpSamplePercent: 50,
        prompt: null,
        fallbackModel: savedFallback,
      },
    });
    const mutations = [];
    const operations = makeOperations();
    operations.mutate = async (plugin, method, params) => {
      mutations.push({ plugin, method, params });
      return { kind: 'committed', revision: 3 };
    };
    const host = {
      async query(plugin, method) {
        if (plugin === 'settings' && method === 'models') {
          return { kind: 'page', revision: 1, choices: [], defaultModel: null, next: null };
        }
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };
    const general = createGeneralSettings(host, operations, () => true);
    general.activate();
    await flush();

    general.open({ request: general.action(), kind: 'predictions' });
    await flush();
    assert.deepEqual(general.predictionEditor()?.fallbackModel, savedFallback);
    assert.equal(general.dirty(), false);

    general.restorePredictions(general.action());
    assert.equal(general.predictionEditor()?.fallbackModel, null);
    assert.equal(general.dirty(), true);

    await general.save(general.action());
    assert.equal(mutations.length, 1);
    assert.equal(mutations[0].params.mutation.kind, 'message_predictions');
    assert.equal(mutations[0].params.mutation.settings.fallbackModel, null);
  } finally {
    drainCleanups();
  }
});

test('predictions editor reloads models after deactivate and on snapshot restore', async () => {
  resetGlobals();
  try {
    const savedFallback = {
      connectionId: '11111111-1111-4111-8111-111111111111',
      modelId: 'gpt-4o-mini',
    };
    const modelChoice = {
      selection: savedFallback,
      label: 'GPT-4o Mini',
      connectionName: 'OpenAI',
    };
    const prefs = makePreferences({
      revision: 3,
      predictions: {
        enabled: true,
        ordinarySessionsOnly: false,
        liveSamplePercent: 100,
        catchUpSamplePercent: 50,
        prompt: null,
        fallbackModel: savedFallback,
      },
    });
    let modelQueries = 0;
    const deferredModels = [];
    const host = {
      async query(plugin, method) {
        if (plugin === 'settings' && method === 'models') {
          modelQueries += 1;
          return new Promise((resolve) => {
            deferredModels.push(resolve);
          });
        }
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };

    const general = createGeneralSettings(host, makeOperations(), () => true);
    general.activate();
    await flush();

    general.open({ request: general.action(), kind: 'predictions' });
    assert.equal(modelQueries, 1);
    assert.equal(general.predictionModelsLoading(), true);

    // Dirty draft stays open across deactivate(), while the in-flight model fetch is cancelled.
    general.editPrediction(general.action(), { field: 'ordinarySessionsOnly', value: true });
    general.deactivate();
    assert.equal(general.predictionEditor()?.kind, 'predictions');
    assert.equal(general.predictionModelsLoading(), false);

    deferredModels.shift()({
      kind: 'page',
      revision: 1,
      choices: [modelChoice],
      defaultModel: null,
      next: null,
    });
    await flush();
    assert.equal(general.predictionModels().length, 0);

    // Re-activating must reload the model catalog instead of leaving choices empty.
    general.activate();
    assert.equal(modelQueries, 2);
    assert.equal(general.predictionModelsLoading(), true);
    deferredModels.shift()({
      kind: 'page',
      revision: 1,
      choices: [modelChoice],
      defaultModel: null,
      next: null,
    });
    await flush();
    assert.equal(general.predictionModelsLoading(), false);
    assert.deepEqual(general.predictionModels(), [modelChoice]);

    // Snapshot restore starts in loading state until activate() populates the catalog.
    const snapshot = general.snapshot();
    const restored = createGeneralSettings(host, makeOperations(), () => true, snapshot);
    assert.equal(restored.predictionEditor()?.kind, 'predictions');
    assert.equal(restored.predictionModelsLoading(), true);
    restored.activate();
    assert.equal(modelQueries, 3);
    deferredModels.shift()({
      kind: 'page',
      revision: 1,
      choices: [modelChoice],
      defaultModel: null,
      next: null,
    });
    await flush();
    assert.equal(restored.predictionModelsLoading(), false);
    assert.deepEqual(restored.predictionModels(), [modelChoice]);
  } finally {
    drainCleanups();
  }
});

test('refresh and re-activation keep cached facts populated while reloading', async () => {
  resetGlobals();
  const deferredQueries = [];
  const host = {
    query(service, method) {
      if (service === 'settings' && method === 'assistantPreferences') {
        return new Promise((resolve) => deferredQueries.push(resolve));
      }
      throw new Error(`unexpected query ${service}.${method}`);
    },
    async subscribe() {
      return makeStream();
    },
  };
  try {
    const general = createGeneralSettings(host, makeOperations(), () => true);
    general.activate();
    assert.equal(general.facts(), null);
    deferredQueries.shift()(makePreferences({ revision: 1, displayName: 'Ada' }));
    await flush();
    assert.equal(general.facts()?.revision, 1);

    // Foreground refresh must not wipe facts to null while the reload is in flight.
    general.refresh();
    assert.equal(general.loading(), true);
    assert.equal(general.facts()?.revision, 1);
    deferredQueries.shift()(makePreferences({ revision: 2, displayName: 'Grace' }));
    await flush();
    assert.equal(general.loading(), false);
    assert.equal(general.facts()?.revision, 2);
    assert.equal(general.facts()?.displayName, 'Grace');

    // Switching away and back must also keep cached facts while re-activating.
    general.deactivate();
    assert.equal(general.facts()?.revision, 2);
    general.activate();
    assert.equal(general.loading(), true);
    assert.equal(general.facts()?.revision, 2);
    deferredQueries.shift()(makePreferences({ revision: 3, displayName: 'Linus' }));
    await flush();
    assert.equal(general.loading(), false);
    assert.equal(general.facts()?.revision, 3);
  } finally {
    drainCleanups();
  }
});

test('shell editor auto-fills and switches detected Git Bash candidates', async () => {
  resetGlobals();
  try {
    const candidates = [
      String.raw`C:\Program Files\Git\bin\bash.exe`,
      String.raw`C:\Users\Ada\scoop\apps\git\current\bin\bash.exe`,
    ];
    const prefs = makePreferences({
      revision: 2,
      shell: { preference: 'auto', executable: '', titles: true },
      gitBashCandidates: candidates,
    });
    const mutations = [];
    const operations = makeOperations();
    operations.mutate = async (plugin, method, params) => {
      mutations.push({ plugin, method, params });
      return { kind: 'committed', revision: 3 };
    };
    const host = {
      async query() {
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };
    const general = createGeneralSettings(host, operations, () => true);
    general.activate();
    await flush();

    general.open({ request: general.action(), kind: 'shell' });
    general.editShell({ request: general.action(), change: { preference: 'git_bash' } });
    assert.equal(general.editor()?.executable, candidates[0]);

    general.useGitBashCandidate({ request: general.action(), executable: candidates[1] });
    assert.equal(general.editor()?.executable, candidates[1]);
    await general.save(general.action());
    assert.equal(mutations.length, 1);
    assert.deepEqual(mutations[0].params.mutation, {
      kind: 'shell',
      value: { preference: 'git_bash', executable: candidates[1], titles: true },
    });
  } finally {
    drainCleanups();
  }
});

test('shell editor drops the autofilled path when returning to Automatic', async () => {
  resetGlobals();
  try {
    const candidates = [String.raw`C:\Program Files\Git\bin\bash.exe`];
    const prefs = makePreferences({
      revision: 2,
      shell: { preference: 'auto', executable: '', titles: true },
      gitBashCandidates: candidates,
    });
    const host = {
      async query() {
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };
    const general = createGeneralSettings(host, makeOperations(), () => true);
    general.activate();
    await flush();

    general.open({ request: general.action(), kind: 'shell' });
    general.editShell({ request: general.action(), change: { preference: 'git_bash' } });
    assert.equal(general.editor()?.executable, candidates[0]);
    assert.equal(general.dirty(), true);

    general.editShell({ request: general.action(), change: { preference: 'auto' } });
    assert.equal(general.editor()?.executable, '');
    assert.equal(general.dirty(), false);
  } finally {
    drainCleanups();
  }
});

test('shell editor tolerates preferences without Git Bash candidates', async () => {
  resetGlobals();
  try {
    const prefs = makePreferences({
      revision: 2,
      shell: { preference: 'auto', executable: '', titles: true },
      gitBashCandidates: undefined,
    });
    const host = {
      async query() {
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };
    const general = createGeneralSettings(host, makeOperations(), () => true);
    general.activate();
    await flush();

    general.open({ request: general.action(), kind: 'shell' });
    general.editShell({ request: general.action(), change: { preference: 'git_bash' } });
    assert.equal(general.editor()?.executable, '');
    general.useGitBashCandidate({
      request: general.action(),
      executable: String.raw`C:\Program Files\Git\bin\bash.exe`,
    });
    assert.equal(general.editor()?.executable, '');
  } finally {
    drainCleanups();
  }
});

test('botChoiceAutoExpire commits valid thresholds and skips redundant same-value updates', async () => {
  resetGlobals();
  try {
    let prefs = makePreferences({ revision: 4, botChoiceAutoExpire: 'off' });
    const mutations = [];
    const host = {
      async query() {
        return prefs;
      },
      async subscribe() {
        const stream = makeStream();
        stream.push(prefs);
        return stream;
      },
    };
    const operations = makeOperations();
    operations.mutate = async (service, method, input) => {
      mutations.push({ service, method, input });
      if (service === 'settings' && method === 'updateAssistantPreferences') {
        prefs = {
          ...prefs,
          revision: prefs.revision + 1,
          botChoiceAutoExpire: input.mutation.value,
        };
        return { kind: 'committed', revision: prefs.revision };
      }
      throw new Error('unexpected mutation: ' + service + '.' + method);
    };
    const general = createGeneralSettings(host, operations, () => true);
    general.activate();
    await flush();

    await general.botChoiceAutoExpire({ request: general.action(), value: 'off' });
    assert.equal(mutations.length, 0);

    await general.botChoiceAutoExpire({ request: general.action(), value: '3d' });
    assert.equal(mutations.length, 1);
    assert.deepEqual(mutations[0], {
      service: 'settings',
      method: 'updateAssistantPreferences',
      input: {
        expectedRevision: 4,
        mutation: { kind: 'bot_choice_auto_expire', value: '3d' },
      },
    });
    assert.equal(general.facts()?.botChoiceAutoExpire, '3d');
  } finally {
    drainCleanups();
  }
});
