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

const LOCAL_ROOT = 'root-mac-local';
const REMOTE_ROOT = 'root-win-remote';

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
  computed: (read) => read,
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
  platform: { os: 'macos', desktop: true, idiom: 'desktop' },
  openUrl() {
    return Promise.resolve();
  },
};

globalThis.__makaTestHost = {
  rootId: LOCAL_ROOT,
  systemLocale: 'en',
};

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === 'nsh') return { url: 'maka-test:///nsh', shortCircuit: true };
    if (specifier === 'maka/host') return { url: 'maka-test:///maka-host', shortCircuit: true };
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
      try {
        return nextResolve(specifier, context);
      } catch {
        const base = new URL(specifier, context.parentURL);
        const tsPath = specifier.endsWith('.js')
          ? fileURLToPath(base).replace(/\.js$/, '.ts')
          : `${fileURLToPath(base)}.ts`;
        if (existsSync(tsPath)) return { url: pathToFileURL(tsPath).href, shortCircuit: true };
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
          'const api = globalThis.__makaTestNsh; export const { signal, computed, batch, cleanup, effect, untracked, openUrl, platform } = api;',
      };
    }
    if (url === 'maka-test:///maka-host') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = globalThis.__makaTestHost;',
      };
    }
    return nextLoad(url, context);
  },
});

const { promptTemplates } = await import('../app/promptTemplates.ts');
const { currentLocale, setLocaleAuthorityRoot } = await import('../app/locale.ts');
const { createGeneralSettings } = await import('../app/generalSettingsState.ts');
const { createMessagePrediction, invalidatePredictionPreferences, observePredictionPreferences } =
  await import('../app/messagePrediction.ts');
const {
  backendPreferenceToRoleBackend,
  effectiveHostRootId,
  recentRoleSlugs,
  rememberUsedRole,
  stageRoleNavigation,
  takeRoleNavigation,
} = await import('../app/roleSettingsState.ts');
const { resolveScopedCreateBackend } = await import('../app/modelSelection.ts');

function flush() {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function makeTemplate(overrides = {}) {
  return {
    id: 'tpl-1',
    name: 'review',
    title: 'Code review',
    content: 'Review carefully.',
    updatedAt: 1000,
    ...overrides,
  };
}

function makePreferences(overrides = {}) {
  return {
    revision: 1,
    displayName: 'User',
    avatar: null,
    useGlobalInstructions: true,
    automaticTitle: true,
    defaultSandboxMode: 'workspace_write',
    language: 'en',
    resolvedLanguage: 'en',
    compactionPrompt: '',
    compactionPromptDefault: '',
    predictions: {
      enabled: true,
      prompt: 'Predict next',
      defaultPrompt: 'Predict next',
    },
    promptTemplates: [],
    shell: { preference: 'auto', executable: null },
    ...overrides,
  };
}

function makeSettingsOperations(host) {
  const error = Object.assign(() => '', { set() {} });
  const notice = Object.assign(() => '', { set() {} });
  return {
    busy: () => false,
    pendingKnown: () => true,
    pending: () => [],
    error,
    notice,
    report(reason) {
      throw reason;
    },
    run: (fn) => Promise.resolve().then(fn),
    mutate: (endpoint, method, input) => host.mutate(endpoint, method, input),
  };
}

test('promptTemplates isolates revisions per root and merges local Desktop templates into remote composer', () => {
  const localReview = makeTemplate({ id: 'local-1', name: 'review', content: 'Local review' });
  const localTranslate = makeTemplate({
    id: 'local-2',
    name: 'translate',
    content: 'Translate to ZH',
  });
  const remoteReview = makeTemplate({ id: 'remote-1', name: 'review', content: 'Remote review' });
  const remoteDeploy = makeTemplate({ id: 'remote-2', name: 'deploy', content: 'Deploy prod' });

  promptTemplates.observe(
    { revision: 12, promptTemplates: [localReview, localTranslate] },
    LOCAL_ROOT,
  );
  // A higher-revision remote root with empty templates must not wipe or block local updates.
  promptTemplates.observe({ revision: 80, promptTemplates: [] }, REMOTE_ROOT);

  assert.deepEqual(
    promptTemplates.templates(LOCAL_ROOT).map((t) => t.name),
    ['review', 'translate'],
  );
  assert.deepEqual(promptTemplates.templates(REMOTE_ROOT), []);

  // Remote composer still offers local Desktop shortcuts out of the box.
  assert.deepEqual(
    promptTemplates.composerTemplates(REMOTE_ROOT).map((t) => t.name),
    ['review', 'translate'],
  );

  // Local revision 13 (< remote 80) still advances normally.
  const localNew = makeTemplate({ id: 'local-3', name: 'summary', content: 'Summarize' });
  promptTemplates.observe(
    { revision: 13, promptTemplates: [localReview, localTranslate, localNew] },
    LOCAL_ROOT,
  );
  assert.deepEqual(
    promptTemplates.templates(LOCAL_ROOT).map((t) => t.name),
    ['review', 'translate', 'summary'],
  );

  // When remote defines its own templates, remote wins on duplicate names and keeps local extras.
  promptTemplates.observe(
    { revision: 81, promptTemplates: [remoteReview, remoteDeploy] },
    REMOTE_ROOT,
  );
  assert.deepEqual(
    promptTemplates.templates(REMOTE_ROOT).map((t) => t.name),
    ['review', 'deploy'],
  );
  const remoteComposer = promptTemplates.composerTemplates(REMOTE_ROOT);
  assert.deepEqual(
    remoteComposer.map((t) => [t.name, t.content]),
    [
      ['review', 'Remote review'],
      ['deploy', 'Deploy prod'],
      ['translate', 'Translate to ZH'],
      ['summary', 'Summarize'],
    ],
  );
});

test('remote GeneralSettings never mutates Desktop window locale or blocks local language updates', async () => {
  const localPrefs = makePreferences({
    revision: 5,
    language: 'zh-CN',
    resolvedLanguage: 'zh-CN',
  });
  const remotePrefs = makePreferences({
    revision: 99,
    language: 'ja',
    resolvedLanguage: 'ja',
  });

  const localLocaleCallbacks = [];
  const remoteLocaleCallbacks = [];

  const localHost = {
    rootId: LOCAL_ROOT,
    query: async () => localPrefs,
    mutate: async () => ({ kind: 'committed', revision: 6 }),
  };
  const remoteHost = {
    rootId: REMOTE_ROOT,
    query: async () => remotePrefs,
    mutate: async () => ({ kind: 'committed', revision: 100 }),
  };

  const localGeneral = createGeneralSettings(
    localHost,
    makeSettingsOperations(localHost),
    () => true,
    undefined,
    (locale) => localLocaleCallbacks.push(locale),
  );
  const remoteGeneral = createGeneralSettings(
    remoteHost,
    makeSettingsOperations(remoteHost),
    () => true,
    undefined,
    (locale) => remoteLocaleCallbacks.push(locale),
  );

  await localGeneral.initializeLanguage();
  assert.equal(currentLocale(), 'zh-CN');
  assert.deepEqual(localLocaleCallbacks, ['zh-CN']);

  // Remote root with higher revision and different language must not hijack Desktop window locale.
  await remoteGeneral.initializeLanguage();
  assert.equal(currentLocale(), 'zh-CN');
  assert.deepEqual(remoteLocaleCallbacks, []);

  // Changing language on local root (revision 6 < remote 99) must still take effect.
  localGeneral.activate();
  await flush();
  await localGeneral.language({
    request: localGeneral.action(),
    preference: 'fr',
  });
  assert.equal(currentLocale(), 'fr');
  assert.equal(localLocaleCallbacks.at(-1), 'fr');

  // On Web (rootId === '__web__'), only the active main conversation root may mutate window locale,
  // even when preferredRootId still points at an earlier Fleet root.
  const prevRootId = globalThis.__makaTestHost.rootId;
  globalThis.__makaTestHost.rootId = '__web__';
  globalThis.__makaTestHost.preferredRootId = () => 'web-root-a';
  setLocaleAuthorityRoot('web-root-a');
  try {
    const webLocaleCallbacksA = [];
    const webLocaleCallbacksB = [];
    const webHostA = {
      rootId: 'web-root-a',
      query: async () =>
        makePreferences({ revision: 1, language: 'zh-CN', resolvedLanguage: 'zh-CN' }),
      mutate: async () => ({ kind: 'committed', revision: 2 }),
    };
    const webHostB = {
      rootId: 'web-root-b',
      query: async () => makePreferences({ revision: 20, language: 'de', resolvedLanguage: 'de' }),
      mutate: async () => ({ kind: 'committed', revision: 21 }),
    };
    const webGeneralA = createGeneralSettings(
      webHostA,
      makeSettingsOperations(webHostA),
      () => true,
      undefined,
      (locale) => webLocaleCallbacksA.push(locale),
    );
    const webGeneralB = createGeneralSettings(
      webHostB,
      makeSettingsOperations(webHostB),
      () => true,
      undefined,
      (locale) => webLocaleCallbacksB.push(locale),
    );
    await webGeneralA.initializeLanguage();
    assert.equal(currentLocale(), 'zh-CN');
    assert.deepEqual(webLocaleCallbacksA, ['zh-CN']);

    await webGeneralB.initializeLanguage();
    assert.equal(currentLocale(), 'zh-CN');
    assert.deepEqual(webLocaleCallbacksB, []);

    // Navigating the main sidebar to root B transfers locale authority to B even if preferredRootId is still A.
    setLocaleAuthorityRoot('web-root-b');
    webGeneralB.activate();
    await flush();
    await webGeneralB.language({
      request: webGeneralB.action(),
      preference: 'ja',
    });
    assert.equal(currentLocale(), 'ja');
    assert.equal(webLocaleCallbacksB.at(-1), 'ja');

    // Viewing/mutating root A in Settings while main view is on B must not hijack the window locale.
    webGeneralA.activate();
    await flush();
    await webGeneralA.language({
      request: webGeneralA.action(),
      preference: 'es',
    });
    assert.equal(currentLocale(), 'ja');
  } finally {
    setLocaleAuthorityRoot(null);
    globalThis.__makaTestHost.rootId = prevRootId;
    delete globalThis.__makaTestHost.preferredRootId;
  }

  while (cleanupHandlers.length > 0) cleanupHandlers.pop()();
});

test('Bot navigation follows live heads per root and never reopens an archived registration', async (t) => {
  const { createRootCatalog } = await import('../app/rootCatalog.ts');
  const { selectBotOnRoot } = await import('../app/sidebarMultiComputer.ts');
  const heads = new Map();
  const roots = [LOCAL_ROOT, REMOTE_ROOT].map((rootId) => ({
    rootId,
    connected: true,
    endpoints: ['agent'],
  }));
  const cleanupStart = cleanupHandlers.length;
  t.after(() => {
    while (cleanupHandlers.length > cleanupStart) cleanupHandlers.pop()();
    delete globalThis.__makaTestHost.rootSubscribe;
    delete globalThis.__makaTestHost.rootQuery;
  });
  globalThis.__makaTestHost.rootQuery = async () => ({ kind: 'projects', projects: [] });
  globalThis.__makaTestHost.rootSubscribe = async (rootId, _, method) => ({
    next: () =>
      new Promise((resolve) => {
        if (method === 'watchBotOutbox') heads.set(rootId, resolve);
      }),
    close: async () => {},
  });
  const catalog = createRootCatalog(
    () => true,
    () => roots,
    () => {},
    {
      excludeCatalogRootId: () => LOCAL_ROOT,
    },
  );
  await flush();
  const events = [];
  const open = (rootId, leave) =>
    selectBotOnRoot({
      rootId,
      activeSessionId: () => catalog.botStates().get(rootId).activeSessionId,
      current: () => true,
      ensureBotSession: async (root) => {
        events.push(['openBot', root]);
        return 'replacement';
      },
      switchSelection: async (ref, current) => {
        if (leave) await leave;
        if (!current()) return false;
        events.push(['select', ref]);
        return true;
      },
    });
  const frame = { isBot: true, through: 0, readThrough: 0 };
  heads.get(LOCAL_ROOT)({ ...frame, sessionId: 'local', activeSessionId: 'local' });
  heads.get(REMOTE_ROOT)({ ...frame, sessionId: 'remote', activeSessionId: 'remote' });
  await flush();
  const switched = open(REMOTE_ROOT);
  assert.deepEqual(events, [
    ['select', { rootId: REMOTE_ROOT, sessionId: 'remote', kind: 'agent' }],
  ]);
  assert.equal(await switched, true);

  const leave = Promise.withResolvers();
  const pending = open(REMOTE_ROOT, leave.promise);
  heads.get(REMOTE_ROOT)({ ...frame, sessionId: 'remote' });
  await flush();
  leave.resolve();
  assert.equal(await pending, false);
  assert.equal(catalog.botStates().get(REMOTE_ROOT).sessionId, 'remote');
  await open(REMOTE_ROOT);
  await open(LOCAL_ROOT);
  assert.deepEqual(events.slice(1), [
    ['openBot', REMOTE_ROOT],
    ['select', { rootId: REMOTE_ROOT, sessionId: 'replacement', kind: 'agent' }],
    ['select', { rootId: LOCAL_ROOT, sessionId: 'local', kind: 'agent' }],
  ]);
  heads.get(LOCAL_ROOT)(null);
  await flush();
  assert.equal(catalog.botStates().get(LOCAL_ROOT).activeSessionId, null);
});

test('messagePrediction isolates preferences and revisions per root', async () => {
  const predLocalRoot = 'root-pred-local';
  const predRemoteRoot = 'root-pred-remote';
  const localRevision10 = makePreferences({
    revision: 10,
    predictions: { enabled: true, prompt: 'Local', defaultPrompt: 'Local' },
  });
  const remoteRevision90Disabled = makePreferences({
    revision: 90,
    predictions: { enabled: false, prompt: 'Remote', defaultPrompt: 'Remote' },
  });
  const remoteRevision91Disabled = makePreferences({
    revision: 91,
    predictions: { enabled: false, prompt: 'Remote', defaultPrompt: 'Remote' },
  });

  observePredictionPreferences(localRevision10, predLocalRoot);
  observePredictionPreferences(remoteRevision90Disabled, predRemoteRoot);
  invalidatePredictionPreferences(91, predRemoteRoot);

  let localGenerated = 0;
  let remoteGenerated = 0;
  const localSuggestions = [];
  const localController = createMessagePrediction({
    rootId: predLocalRoot,
    sessionId: 'sess-local',
    preferences: async () => localRevision10,
    begin: async () => {
      localGenerated += 1;
      let done = false;
      return {
        cancel() {},
        async next() {
          if (done) return null;
          done = true;
          return {
            kind: 'finished',
            cleanupError: null,
            reply: {
              receipt: {
                kind: 'recorded',
                outcome: {
                  kind: 'returned',
                  result: {
                    kind: 'success',
                    value: {
                      sourceTurnId: 't1',
                      policyRevision: 10,
                      suggestion: 'Next local step',
                    },
                  },
                },
              },
            },
          };
        },
      };
    },
    changed(value) {
      if (value) localSuggestions.push(value.text);
    },
    report(err) {
      throw err;
    },
  });

  const remoteController = createMessagePrediction({
    rootId: predRemoteRoot,
    sessionId: 'sess-remote',
    preferences: async () => remoteRevision91Disabled,
    begin: async () => {
      remoteGenerated += 1;
      throw new Error('remote predictions are disabled');
    },
    changed() {},
    report(err) {
      throw err;
    },
  });

  localController.source('t1', 'live');
  localController.eligible(true, 'empty');
  remoteController.source('t1', 'live');
  remoteController.eligible(true, 'empty');
  await flush();

  assert.equal(localGenerated, 1);
  assert.deepEqual(localSuggestions, ['Next local step']);
  assert.equal(remoteGenerated, 0);
  localController.dispose();
  remoteController.dispose();
});

test('roleSettingsState isolates recent roles and staged role navigation per root', () => {
  rememberUsedRole('reviewer', LOCAL_ROOT);
  rememberUsedRole('architect', LOCAL_ROOT);
  rememberUsedRole('ops', REMOTE_ROOT);

  assert.deepEqual(recentRoleSlugs(LOCAL_ROOT), ['architect', 'reviewer']);
  assert.deepEqual(recentRoleSlugs(REMOTE_ROOT), ['ops']);

  stageRoleNavigation({ kind: 'edit', slug: 'ops' }, REMOTE_ROOT);
  assert.equal(takeRoleNavigation(LOCAL_ROOT), null);
  assert.deepEqual(takeRoleNavigation(REMOTE_ROOT), { kind: 'edit', slug: 'ops' });
  assert.equal(takeRoleNavigation(REMOTE_ROOT), null);

  assert.equal(effectiveHostRootId(REMOTE_ROOT, LOCAL_ROOT), REMOTE_ROOT);
  assert.equal(effectiveHostRootId(LOCAL_ROOT, LOCAL_ROOT), null);
  assert.equal(effectiveHostRootId(null, LOCAL_ROOT), null);

  assert.deepEqual(
    backendPreferenceToRoleBackend({
      kind: 'model',
      hostRootId: REMOTE_ROOT,
      connectionId: 'conn-remote',
      modelId: 'gpt-5',
      serviceTier: 'fast',
      thinkingLevel: 'high',
    }),
    {
      kind: 'model',
      hostRootId: REMOTE_ROOT,
      connection: 'conn-remote',
      modelId: 'gpt-5',
      serviceTier: 'fast',
      thinkingLevel: 'high',
    },
  );
  assert.deepEqual(
    backendPreferenceToRoleBackend({
      kind: 'executor',
      selection: {
        hostRootId: REMOTE_ROOT,
        executor: 'external',
        settings: { runtime: 'codex', model: 'gpt-5.4', thinkingLevel: 'high' },
      },
    }),
    {
      kind: 'executor',
      selection: {
        hostRootId: REMOTE_ROOT,
        executor: 'external',
        settings: { runtime: 'codex', model: 'gpt-5.4', thinkingLevel: 'high' },
      },
    },
  );
});

test('resolveScopedCreateBackend prefers validated recentModel, normalizes stale tiers, and falls back to defaultTarget', async () => {
  // 1. Validated recent external agent is preserved verbatim.
  const externalBackend = {
    kind: 'executor',
    selection: {
      executor: 'external',
      settings: { runtime: 'codex', model: 'gpt-5.4', thinkingLevel: 'high' },
    },
  };
  let defaultTargetQueried = false;
  const resolvedExternal = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: externalBackend, label: 'Codex' }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: externalBackend,
        label: 'Codex',
        thinkingLevels: ['low', 'medium', 'high'],
        defaultThinkingLevel: 'medium',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => {
      defaultTargetQueried = true;
      return { connectionId: 'openai', modelId: 'gpt-5' };
    },
  });
  assert.deepEqual(resolvedExternal, externalBackend);
  assert.equal(defaultTargetQueried, false);

  // 2. Stale serviceTier on a remembered model is normalized via selectionForChoice.
  const staleTierBackend = {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-opus-4-6',
    serviceTier: 'fast',
    thinkingLevel: 'high',
  };
  const resolvedNormalized = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: staleTierBackend }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: {
          kind: 'model',
          connectionId: 'anthropic',
          modelId: 'claude-opus-4-6',
          thinkingLevel: null,
        },
        label: 'Claude Opus 4.6',
        thinkingLevels: ['low', 'medium', 'high'],
        defaultThinkingLevel: 'medium',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => null,
  });
  assert.deepEqual(resolvedNormalized, {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-opus-4-6',
    serviceTier: null,
    thinkingLevel: 'high',
  });

  // 2b. Unsupported thinkingLevel on a remembered model clears explicit effort while keeping the model.
  const staleEffortBackend = {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-sonnet-4-6',
    thinkingLevel: 'high',
  };
  const resolvedClearedEffort = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({ backend: staleEffortBackend }),
    checkModel: async () => ({
      kind: 'ready',
      choice: {
        selection: {
          kind: 'model',
          connectionId: 'anthropic',
          modelId: 'claude-sonnet-4-6',
          thinkingLevel: null,
        },
        label: 'Claude Sonnet 4.6',
        thinkingLevels: ['low'],
        defaultThinkingLevel: 'low',
        serviceTiers: [],
      },
    }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedClearedEffort, {
    kind: 'model',
    connectionId: 'anthropic',
    modelId: 'claude-sonnet-4-6',
    thinkingLevel: null,
  });

  // 3. Unavailable recentModel falls back cleanly to Host defaultTarget.
  const resolvedFallback = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => ({
      backend: {
        kind: 'model',
        connectionId: 'deleted',
        modelId: 'old',
        thinkingLevel: null,
      },
    }),
    checkModel: async () => ({ kind: 'unavailable' }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedFallback, {
    kind: 'model',
    connectionId: 'openai',
    modelId: 'gpt-5.4',
    thinkingLevel: null,
  });

  // 4. Failing recentModel lookup does not block fallback to defaultTarget.
  const resolvedAfterError = await resolveScopedCreateBackend({
    hasSettings: true,
    recentModel: async () => {
      throw new Error('journal busy');
    },
    checkModel: async () => ({ kind: 'unavailable' }),
    defaultTarget: async () => ({ connectionId: 'openai', modelId: 'gpt-5.4' }),
  });
  assert.deepEqual(resolvedAfterError, {
    kind: 'model',
    connectionId: 'openai',
    modelId: 'gpt-5.4',
    thinkingLevel: null,
  });
});
