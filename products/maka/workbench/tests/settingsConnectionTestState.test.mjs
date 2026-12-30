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
function makeSignal(initial) {
  let value = initial;
  const read = () => value;
  read.set = (next) => {
    value = typeof next === 'function' ? next(value) : next;
  };
  read.update = (fn) => {
    value = fn(value);
  };
  return read;
}
function makeComputed(fn) {
  return () => fn();
}
globalThis.__makaConnectionTestNsh = {
  signal: makeSignal,
  computed: makeComputed,
  batch: (fn) => fn(),
  Clipboard: {
    writeText() {
      return Promise.resolve('copied');
    },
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
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === 'nsh') return { url: 'maka-test:///nsh-connection', shortCircuit: true };
    if (specifier === 'maka/host')
      return { url: 'maka-test:///maka-host-connection', shortCircuit: true };
    if ((specifier.startsWith('./') || specifier.startsWith('../')) && context.parentURL) {
      try {
        return nextResolve(specifier, context);
      } catch {
        const base = new URL(specifier, context.parentURL);
        const filePath = fileURLToPath(base);
        const candidates = filePath.endsWith('.js')
          ? [filePath.slice(0, -3) + '.ts', filePath]
          : [filePath + '.ts', filePath + '/index.ts'];
        for (const candidate of candidates) {
          if (existsSync(candidate)) {
            return { url: pathToFileURL(candidate).href, shortCircuit: true };
          }
        }
      }
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === 'maka-test:///nsh-connection') {
      return {
        format: 'module',
        shortCircuit: true,
        source:
          'const api = globalThis.__makaConnectionTestNsh; export const { signal, computed, batch, Clipboard, cleanup, effect, untracked, openUrl } = api;',
      };
    }
    if (url === 'maka-test:///maka-host-connection') {
      return {
        format: 'module',
        shortCircuit: true,
        source: 'export const host = { systemLocale: "en" };',
      };
    }
    return nextLoad(url, context);
  },
});
function drainCleanups() {
  while (cleanupHandlers.length > 0) cleanupHandlers.pop()();
}
let createModelSettings;
try {
  ({ createModelSettings } = await import('../app/settings.ts'));
} finally {
  hooks.deregister();
  delete globalThis.__makaConnectionTestNsh;
}

const connectionId = 'openai';
const baseUrl = 'https://api.openai.com/v1';
const providerIdentity = {
  packageId: 'maka.providers',
  entryId: 'maka.providers',
  scope: 'profile',
  name: 'openai',
};
const provider = {
  identity: providerIdentity,
  descriptor: {
    label: 'OpenAI',
    customEndpoint: true,
    discovery: true,
    configurationSchema: { properties: { baseUrl: { type: 'string' } } },
    configurationDefaults: { baseUrl },
    authentication: [{ id: 'api-key', label: 'API key', interactive: false, inputSchema: {} }],
    anonymous: false,
  },
};

function editing(overrides = {}) {
  return {
    discoveredModelIds: ['existing-model'],
    enabledModelIds: ['existing-model'],
    modelOverrides: {},
    requestBodyOverlay: null,
    lastTest: null,
    ...overrides,
  };
}

function detail(revision = 1, facts = editing()) {
  return {
    kind: 'ready',
    name: 'OpenAI',
    enabled: true,
    enabledModelCount: facts.enabledModelIds.length,
    target: {
      connectionId,
      revision,
      slug: connectionId,
      provider: providerIdentity,
      configuration: { baseUrl },
    },
    editing: facts,
  };
}

function editorState(revision = 1, facts = editing()) {
  return {
    instance: 1,
    baseline: detail(revision, facts),
    provider,
    name: 'OpenAI',
    slug: connectionId,
    baseUrl,
    serverSideCompaction: false,
    requestCompression: false,
    enabled: true,
    enabledModelIds: [...facts.enabledModelIds],
    overlay: 'null',
    apiKey: '',
  };
}

function snapshot(editor = editorState()) {
  return {
    page: 'connection',
    connections: [
      {
        editable: true,
        basis: { connectionId, revision: editor.baseline.target.revision },
        slug: connectionId,
        name: 'OpenAI',
        provider: providerIdentity,
        enabled: true,
        enabledModelCount: editor.baseline.editing.enabledModelIds.length,
        usageLimits: false,
      },
    ],
    providers: [],
    connectionQuery: '',
    providerQuery: '',
    modelQuery: '',
    revision: 1,
    defaultTarget: { connectionId, modelId: 'existing-model' },
    next: null,
    providerNext: null,
    editor,
    model: null,
    credential: {
      locator: { scope: 'connection', connectionId, kind: 'provider' },
      configured: true,
      credentialId: 'credential-1',
      revision: 1,
      updatedAt: null,
    },
    discovery: 'idle',
    confirmation: null,
    selectedExternal: null,
    initialModel: null,
  };
}

function committedTest(overrides = {}) {
  return {
    kind: 'committed',
    test: {
      kind: 'verified',
      checkedAt: '2026-12-23T01:00:00Z',
      modelId: 'existing-model',
      latencyMs: 42,
      ...overrides,
    },
    connection: { connectionId, revision: 3 },
    catalogRevision: 4,
  };
}

function createHarness(t, options = {}) {
  const s = makeSignal;
  let current = options.editor ?? editorState();
  const calls = [];
  const errors = [];
  const notice = s('');
  const operations = {
    busy: s(false),
    error: s(''),
    notice,
    pending: s([]),
    pendingKnown: s(true),
    report(reason) {
      errors.push(reason);
    },
    run: async (action) => action(),
    async mutate(endpoint, method, input) {
      calls.push({ endpoint, method, input });
      if (options.mutate) return options.mutate({ endpoint, method, input, calls, setDetail });
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  };
  const host = {
    async query(endpoint, method, input) {
      if (endpoint === 'settings' && method === 'connection') return current;
      if (endpoint === 'settings' && method === 'credentialStatus') {
        return {
          kind: 'status',
          status: {
            locator: { scope: 'connection', connectionId, kind: 'provider' },
            configured: true,
            credentialId: 'credential-1',
            revision: 1,
            updatedAt: null,
          },
        };
      }
      if (endpoint === 'settings' && method === 'connections') {
        return {
          kind: 'page',
          revision: current.target.revision,
          next: null,
          defaultTarget: { connectionId, modelId: 'existing-model' },
          connections: [
            {
              editable: true,
              basis: { connectionId, revision: current.target.revision },
              slug: connectionId,
              name: 'OpenAI',
              provider: providerIdentity,
              enabled: true,
              enabledModelCount: current.editing.enabledModelIds.length,
              usageLimits: false,
            },
          ],
        };
      }
      if (endpoint === 'settings' && method === 'models') {
        return {
          kind: 'ready',
          revision: current.target.revision,
          next: null,
          choices: [],
          defaultModel: null,
        };
      }
      if (endpoint === 'settings' && method === 'resolveModel') return { kind: 'unavailable' };
      throw new Error(`Unexpected query ${endpoint}.${method} ${JSON.stringify(input)}`);
    },
  };
  function setDetail(next) {
    current = next;
  }
  const owner = createModelSettings(host, operations, () => true, undefined, snapshot(current));
  t.after(() => {
    owner.deactivate();
    drainCleanups();
  });
  return {
    owner,
    calls,
    errors,
    notice,
    current: () => current,
    setDetail,
  };
}

async function flush(turns = 12) {
  for (let i = 0; i < turns; i += 1) await Promise.resolve();
}

test('manual model save probes exactly once and a failed probe keeps the model saved', async (t) => {
  let probe = 0;
  const h = createHarness(t, {
    mutate({ endpoint, method, setDetail }) {
      if (endpoint === 'settings' && method === 'update') {
        const facts = editing({
          enabledModelIds: ['existing-model', 'manual-model'],
          modelOverrides: { 'manual-model': {} },
        });
        setDetail(detail(2, facts));
        return { kind: 'committed', connection: { connectionId, revision: 2 } };
      }
      if (endpoint === 'setup' && method === 'testConnection') {
        probe += 1;
        if (probe === 1) {
          return {
            kind: 'committed',
            test: {
              kind: 'failed',
              checkedAt: '2026-12-23T01:00:00Z',
              modelId: 'manual-model',
              latencyMs: 88,
              statusCode: null,
              errorClass: 'network',
            },
            connection: { connectionId, revision: 3 },
            catalogRevision: 4,
          };
        }
        return {
          kind: 'committed',
          test: {
            kind: 'verified',
            checkedAt: '2026-12-23T01:01:00Z',
            modelId: 'manual-model',
            latencyMs: 31,
          },
          connection: { connectionId, revision: 4 },
          catalogRevision: 5,
        };
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  h.owner.editModel({ ...h.owner.action(), id: null });
  h.owner.changeModel({ id: 'manual-model' });
  await flush();
  await h.owner.saveModel(h.owner.modelAction());
  await flush();

  assert.deepEqual(
    h.calls.filter(({ method }) => method === 'testConnection').map(({ input }) => input),
    [{ connectionId, modelId: 'manual-model' }],
  );
  assert.equal(h.owner.modelTest(connectionId, 'manual-model')?.kind, 'failed');
  assert.ok(h.owner.editor()?.baseline?.editing?.enabledModelIds.includes('manual-model'));

  h.owner.editModel({ ...h.owner.action(), id: 'manual-model' });
  h.owner.changeModel({ label: 'Manual Precision' });
  await flush();
  await h.owner.saveModel(h.owner.modelAction());
  await flush();

  assert.deepEqual(
    h.calls.filter(({ method }) => method === 'testConnection').map(({ input }) => input),
    [
      { connectionId, modelId: 'manual-model' },
      { connectionId, modelId: 'manual-model' },
    ],
  );
  assert.equal(h.owner.modelTest(connectionId, 'manual-model')?.kind, 'verified');
  assert.ok(h.owner.editor()?.baseline?.editing?.enabledModelIds.includes('manual-model'));
});

test('successful discovery probes one representative model and updates its row', async (t) => {
  const h = createHarness(t, {
    mutate({ endpoint, method, setDetail }) {
      if (endpoint === 'setup' && method === 'discoverModels') {
        setDetail(detail(2));
        return { kind: 'ready', connection: { connectionId, revision: 2 } };
      }
      if (endpoint === 'setup' && method === 'testConnection') {
        return committedTest();
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.discover(h.owner.action());
  await flush();

  const probes = h.calls.filter(({ method }) => method === 'testConnection');
  assert.equal(probes.length, 1);
  assert.deepEqual(probes[0].input, { connectionId, modelId: null });
  assert.equal(h.owner.representativeTest(connectionId)?.kind, 'verified');
  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'verified');
});

test('a saved model can be explicitly retested and records the new result', async (t) => {
  const h = createHarness(t, {
    mutate({ endpoint, method }) {
      if (endpoint === 'setup' && method === 'testConnection') return committedTest();
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.testModel({ ...h.owner.action(), modelId: 'existing-model' });
  await flush();

  assert.deepEqual(
    h.calls.filter(({ method }) => method === 'testConnection').map(({ input }) => input),
    [{ connectionId, modelId: 'existing-model' }],
  );
  assert.deepEqual(h.owner.modelTest(connectionId, 'existing-model'), {
    kind: 'verified',
    checkedAt: '2026-12-23T01:00:00Z',
    latencyMs: 42,
  });
  assert.equal(h.owner.editor()?.baseline?.editing?.lastTest?.status, 'verified');
});

test('connection material changes hide results from the previous endpoint', async (t) => {
  const initialFacts = editing({
    discoveredModelIds: ['existing-model', 'secondary-model'],
    enabledModelIds: ['existing-model', 'secondary-model'],
  });
  const h = createHarness(t, {
    editor: editorState(1, initialFacts),
    mutate({ endpoint, method, input, setDetail }) {
      if (
        endpoint === 'setup' &&
        method === 'testConnection' &&
        input.modelId === 'secondary-model'
      ) {
        return committedTest({ modelId: 'secondary-model' });
      }
      if (endpoint === 'settings' && method === 'update') {
        const next = detail(4, initialFacts);
        next.target.configuration = { baseUrl: 'https://new.example/v1' };
        setDetail(next);
        return { kind: 'committed', connection: { connectionId, revision: 4 } };
      }
      if (endpoint === 'setup' && method === 'discoverModels') {
        return { kind: 'ready', connection: { connectionId, revision: 4 } };
      }
      if (endpoint === 'setup' && method === 'testConnection' && input.modelId === null) {
        return {
          kind: 'committed',
          test: {
            kind: 'failed',
            checkedAt: '2026-12-23T01:01:00Z',
            modelId: 'existing-model',
            latencyMs: 85,
            statusCode: null,
            errorClass: 'network',
          },
          connection: { connectionId, revision: 5 },
          catalogRevision: 6,
        };
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.testModel({ ...h.owner.action(), modelId: 'secondary-model' });
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'secondary-model')?.kind, 'verified');

  h.owner.edit('baseUrl', 'https://new.example/v1');
  await h.owner.saveConnection(h.owner.action());
  await flush();

  assert.equal(h.owner.modelTest(connectionId, 'secondary-model'), undefined);
  assert.equal(h.owner.representativeTest(connectionId)?.kind, 'failed');
});

test('a delayed probe cannot relabel or roll back a newer configuration', async (t) => {
  const initialFacts = editing({
    discoveredModelIds: ['existing-model', 'secondary-model'],
    enabledModelIds: ['existing-model', 'secondary-model'],
  });
  let finishProbe;
  const probeReply = new Promise((resolve) => {
    finishProbe = resolve;
  });
  const h = createHarness(t, {
    editor: editorState(1, initialFacts),
    mutate({ endpoint, method }) {
      if (endpoint === 'setup' && method === 'testConnection') return probeReply;
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  const probing = h.owner.testModel({ ...h.owner.action(), modelId: 'secondary-model' });
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'secondary-model')?.kind, 'testing');

  const refreshed = detail(4, initialFacts);
  refreshed.target.configuration = { baseUrl: 'https://new.example/v1' };
  h.setDetail(refreshed);
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.editor()?.baseline?.target.revision, 4);

  finishProbe(committedTest({ modelId: 'secondary-model' }));
  await probing;
  await flush();

  assert.equal(h.owner.editor()?.baseline?.target.revision, 4);
  assert.equal(h.owner.editor()?.baseline?.target.configuration.baseUrl, 'https://new.example/v1');
  assert.equal(h.owner.modelTest(connectionId, 'secondary-model'), undefined);

  h.setDetail(detail(5, initialFacts));
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.editor()?.baseline?.target.revision, 5);
  assert.equal(h.owner.modelTest(connectionId, 'secondary-model'), undefined);
});

test('superseded probe reloads the latest connection without overwriting its configuration', async (t) => {
  const latestFacts = editing({
    enabledModelIds: ['latest-model'],
    modelOverrides: { 'latest-model': { displayName: 'Latest' } },
  });
  const h = createHarness(t, {
    mutate({ endpoint, method, setDetail }) {
      if (endpoint === 'setup' && method === 'testConnection') {
        setDetail(detail(9, latestFacts));
        return { kind: 'superseded' };
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.testModel({ ...h.owner.action(), modelId: 'existing-model' });
  await flush();

  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'superseded');
  assert.equal(h.owner.editor()?.baseline?.target.revision, 9);
  assert.deepEqual(h.owner.editor()?.baseline?.editing?.enabledModelIds, ['latest-model']);
  assert.equal(
    h.owner.editor()?.baseline?.editing?.modelOverrides?.['latest-model']?.displayName,
    'Latest',
  );
});

test('a refreshed model override hides badges verified on the previous protocol', async (t) => {
  const responses = editing({
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-responses' } },
  });
  const completions = editing({
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-chat-completions' } },
  });
  let currentFacts = responses;
  const h = createHarness(t, {
    editor: editorState(1, responses),
    mutate({ endpoint, method, setDetail }) {
      if (endpoint === 'setup' && method === 'discoverModels') {
        setDetail(detail(2, currentFacts));
        return { kind: 'ready', connection: { connectionId, revision: 2 } };
      }
      if (endpoint === 'setup' && method === 'testConnection') {
        return committedTest();
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.discover(h.owner.action());
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'verified');
  assert.equal(h.owner.representativeTest(connectionId)?.kind, 'verified');

  currentFacts = completions;
  h.setDetail(detail(4, completions));
  h.owner.refresh();
  await flush();

  assert.equal(h.owner.editor()?.baseline?.target.revision, 4);
  assert.deepEqual(h.owner.editor()?.baseline?.editing?.modelOverrides, completions.modelOverrides);
  assert.equal(h.owner.modelTest(connectionId, 'existing-model'), undefined);
  assert.equal(h.owner.representativeTest(connectionId), undefined);
});

test('restoring a changed probe scope does not resurrect old badges', async (t) => {
  const responses = editing({
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-responses' } },
  });
  const completions = editing({
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-chat-completions' } },
  });
  let currentFacts = responses;
  const h = createHarness(t, {
    editor: editorState(1, responses),
    mutate({ endpoint, method, setDetail }) {
      if (endpoint === 'setup' && method === 'discoverModels') {
        setDetail(detail(2, currentFacts));
        return { kind: 'ready', connection: { connectionId, revision: 2 } };
      }
      if (endpoint === 'setup' && method === 'testConnection') {
        return committedTest();
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.discover(h.owner.action());
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'verified');
  assert.equal(h.owner.representativeTest(connectionId)?.kind, 'verified');

  currentFacts = completions;
  h.setDetail(detail(4, completions));
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'existing-model'), undefined);
  assert.equal(h.owner.representativeTest(connectionId), undefined);

  currentFacts = responses;
  h.setDetail(detail(5, responses));
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.editor()?.baseline?.target.revision, 5);
  assert.equal(h.owner.modelTest(connectionId, 'existing-model'), undefined);
  assert.equal(h.owner.representativeTest(connectionId), undefined);

  const failed = editing({
    modelOverrides: responses.modelOverrides,
    lastTest: {
      status: 'error',
      checkedAt: '2026-12-23T02:00:00Z',
      errorClass: 'network',
    },
  });
  currentFacts = failed;
  h.setDetail(detail(6, failed));
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.editor()?.baseline?.editing?.lastTest?.status, 'error');
  assert.equal(h.owner.modelTest(connectionId, 'existing-model'), undefined);
  assert.equal(h.owner.representativeTest(connectionId), undefined);
});

test('a superseded probe keeps its feedback when newer settings arrive before the reply', async (t) => {
  const ids = ['existing-model', 'secondary-model'];
  const responses = editing({
    discoveredModelIds: ids,
    enabledModelIds: ids,
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-responses' } },
  });
  const completions = editing({
    discoveredModelIds: ids,
    enabledModelIds: ids,
    modelOverrides: { 'existing-model': { apiProtocol: 'openai-chat-completions' } },
  });
  let finishProbe;
  const probeReply = new Promise((resolve) => {
    finishProbe = resolve;
  });
  const h = createHarness(t, {
    editor: editorState(1, responses),
    mutate({ endpoint, method }) {
      if (endpoint === 'setup' && method === 'testConnection') return probeReply;
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  const probing = h.owner.testModel({ ...h.owner.action(), modelId: 'existing-model' });
  await flush();
  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'testing');

  h.setDetail(detail(4, completions));
  h.owner.refresh();
  await flush();
  assert.equal(h.owner.editor()?.baseline?.target.revision, 4);
  assert.equal(h.owner.modelTest(connectionId, 'existing-model'), undefined);

  finishProbe({ kind: 'superseded' });
  await probing;
  await flush();

  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'superseded');
  assert.equal(h.owner.editor()?.baseline?.target.revision, 4);
  assert.deepEqual(h.owner.editor()?.baseline?.editing?.modelOverrides, completions.modelOverrides);
});

test('an unavailable model produces not-applicable state without a persisted test result', async (t) => {
  const h = createHarness(t, {
    mutate({ endpoint, method }) {
      if (endpoint === 'setup' && method === 'testConnection') {
        return { kind: 'rejected', reason: 'no_enabled_model' };
      }
      throw new Error(`Unexpected mutation ${endpoint}.${method}`);
    },
  });

  await h.owner.testModel({ ...h.owner.action(), modelId: 'existing-model' });
  await flush();

  assert.equal(h.owner.modelTest(connectionId, 'existing-model')?.kind, 'not_applicable');
  assert.equal(h.notice()?.key, 'No enabled model was available to test.');
  assert.equal(h.owner.editor()?.baseline?.editing?.lastTest, null);
});
