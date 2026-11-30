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
import { registerHooks } from 'node:module';
import test from 'node:test';

const appRoot = new URL('../app/', import.meta.url);
const native = {
  nsh: `export const signal = initial => { let value = initial; const read = () => value; read.set = next => { value = next; }; return read; }; export const computed = fn => fn; export const cleanup = () => {}; export const browser = { opened: [], available: true }; export const openUrl = async url => { browser.opened.push(url); return {opened: browser.available}; }; export const Clipboard = { writeText: async () => {} };`,
  locale: `export const tr = (key, values) => values ? key.replace(/\\{(\\w+)\\}/g, (_, name) => values[name]) : key;`,
};
const hooks = registerHooks({
  resolve(specifier, context, next) {
    let key = specifier;
    if (context.parentURL?.startsWith(appRoot.href)) {
      if (specifier === './locale') key = 'locale';
    }
    if (key in native)
      return { url: `data:text/javascript,${encodeURIComponent(native[key])}`, shortCircuit: true };
    if (
      context.parentURL?.startsWith(appRoot.href) &&
      specifier.startsWith('.') &&
      !/\.\w+$/.test(specifier)
    )
      return next(`${specifier}.ts`, context);
    return next(specifier, context);
  },
});
const { createSettingsOperations } = await import(new URL('settingsOperations.ts', appRoot));
const { createModelSettings } = await import(new URL('settings.ts', appRoot));
hooks.deregister();

function connectionEditor(dictation) {
  const provider = {
    packageId: 'maka.codex',
    entryId: 'maka.codex',
    scope: 'profile',
    name: 'chatgpt',
  };
  if (dictation)
    Object.assign(provider, {
      packageId: 'maka.providers',
      entryId: 'maka.providers',
      name: 'deepseek',
    });
  const configuration = {
    baseUrl: dictation ? 'https://api.deepseek.com' : 'https://chatgpt.com/backend-api/codex',
  };
  const descriptor = {
    label: 'ChatGPT Subscription',
    anonymous: false,
    discovery: !dictation,
    configurationSchema: { properties: {} },
    configurationDefaults: configuration,
    authentication: [
      dictation
        ? { id: 'api-key', interactive: false, label: 'API key' }
        : { id: 'device', interactive: true, label: 'Sign in with ChatGPT' },
    ],
  };
  const status = () => ({
    locator: { scope: 'connection', connectionId: 'connection', kind: 'provider' },
    configured: !!dictation?.saved,
    credentialId: null,
    revision: null,
    updatedAt: null,
  });
  const original = {
    kind: 'ready',
    target: { connectionId: 'connection', revision: 1, slug: 'chatgpt', provider, configuration },
    name: 'ChatGPT Subscription',
    enabled: true,
    editing: {
      discoveredModelIds: [],
      enabledModelIds: [],
      modelOverrides: null,
      requestBodyOverlay: null,
    },
  };
  const api = {
    pendingSettings: async () => [],
    async query(_, method) {
      if (method === 'connection') return original;
      if (method === 'credentialStatus') return { kind: 'status', status: status() };
      if (method === 'connections')
        return {
          kind: 'page',
          connections: [],
          revision: 1,
          next: null,
          defaultTarget: null,
        };
      if (method === 'models')
        return {
          kind: 'ready',
          revision: 1,
          choices: [],
          defaultModel: { kind: 'none' },
          next: null,
        };
      throw new Error(`unexpected query ${method}`);
    },
  };
  const operations = createSettingsOperations(api);
  if (dictation)
    operations.mutate = async (_, method) => {
      assert.equal(method, 'saveCredential');
      if (dictation.reject) return { kind: 'rejected', reason: 'invalid_secret' };
      dictation.saved = true;
      return { kind: 'saved' };
    };
  operations.pendingKnown.set(true);
  const owner = createModelSettings(
    api,
    operations,
    () => true,
    undefined,
    {
      page: 'connection',
      connections: [],
      providers: [],
      connectionQuery: '',
      providerQuery: '',
      modelQuery: '',
      revision: 1,
      defaultTarget: null,
      next: null,
      providerNext: null,
      editor: {
        instance: 1,
        baseline: original,
        provider: {
          identity: provider,
          descriptor,
        },
        name: original.name,
        slug: 'chatgpt',
        baseUrl: original.target.configuration.baseUrl,
        enabled: true,
        serverSideCompaction: false,
        requestCompression: false,
        overlay: 'null',
        apiKey: '',
      },
      model: null,
      credential: status(),
      discovery: 'idle',
      confirmation: null,
      initialModel: null,
    },
    undefined,
    dictation?.enable,
  );

  return { owner, api };
}

test('leaving a connection runs the exit at once when clean and only after discarding edits', async () => {
  const { owner } = connectionEditor();
  const ran = [];
  owner.leave(() => ran.push('clean'));
  owner.edit('name', 'A personal name');
  owner.leave(() => ran.push('kept'));
  assert.equal(owner.discardTarget(), 'connection');
  owner.keepEditing();
  assert.equal(owner.editor().name, 'A personal name');
  owner.leave(() => ran.push('discarded'));
  owner.leave(() => ran.push('later section'));
  owner.discardEdits(owner.action());
  assert.deepEqual(ran, ['clean', 'discarded']);
  assert.equal(owner.page(), 'connections');
});

test('a failed removal keeps the connection and its confirmation available', async () => {
  const { owner, api } = connectionEditor();
  api.settingsMutation = async () => {
    throw new Error('Connection removal failed.');
  };
  owner.confirm({ ...owner.action(), kind: 'connection', modelId: null });
  await owner.remove(owner.removalAction());
  assert.equal(owner.confirmation(), 'connection');
  assert.match(owner.error(), /Connection removal failed/);
  owner.cancelRemoval(owner.removalAction());
  assert.equal(owner.confirmation(), null);
  assert.equal(owner.error(), '');
  assert.equal(owner.editor().name, 'ChatGPT Subscription');
});

test('model key saves apply dictation only after an opted-in DeepSeek credential commits', async () => {
  for (const [optIn, reject] of [
    [false, false],
    [true, true],
    [true, false],
  ]) {
    const selected = [];
    const state = {
      reject,
      saved: false,
      enable: async (id) => {
        assert.equal(state.saved, true);
        selected.push(id);
      },
    };
    const { owner } = connectionEditor(state);
    owner.edit('apiKey', 'fixture-key');
    assert.equal(owner.offersDictation(), true);
    assert.ok(!owner.editor().useForDictation);
    if (optIn) owner.toggleDictation(owner.action());
    assert.deepEqual(selected, []);
    await owner.saveConnection(owner.action());
    assert.deepEqual(selected, optIn && !reject ? ['connection'] : []);
  }
});

test('request compression switch follows schema, defaults, and writes explicit overrides', async () => {
  const provider = {
    packageId: 'maka.codex',
    entryId: 'maka.codex',
    scope: 'profile',
    name: 'chatgpt',
  };
  const descriptor = {
    label: 'ChatGPT Subscription',
    anonymous: false,
    discovery: true,
    configurationSchema: {
      properties: {
        baseUrl: { type: 'string' },
        requestCompression: { $ref: '#/definitions/RequestCompression' },
      },
    },
    configurationDefaults: {
      baseUrl: 'https://chatgpt.com/backend-api/codex',
      requestCompression: 'zstd',
    },
    authentication: [{ id: 'chatgpt', interactive: true, label: 'Sign in with ChatGPT' }],
  };
  let savedConfig = { baseUrl: 'https://chatgpt.com/backend-api/codex' };
  let revision = 1;
  const detail = () => ({
    kind: 'ready',
    target: {
      connectionId: 'connection',
      revision,
      slug: 'chatgpt',
      provider,
      configuration: { ...savedConfig },
    },
    name: 'ChatGPT Subscription',
    enabled: true,
    editing: {
      discoveredModelIds: [],
      enabledModelIds: [],
      modelOverrides: null,
      requestBodyOverlay: null,
    },
  });
  const credentialStatus = {
    locator: { scope: 'connection', connectionId: 'connection', kind: 'provider' },
    configured: true,
    credentialId: 'cred-1',
    revision: 1,
    updatedAt: null,
  };
  const savedPayloads = [];
  const api = {
    pendingSettings: async () => [],
    async query(_, method) {
      if (method === 'connection') return detail();
      if (method === 'provider') return { kind: 'ready', identity: provider, descriptor };
      if (method === 'credentialStatus') return { kind: 'status', status: credentialStatus };
      if (method === 'connections')
        return { kind: 'page', connections: [], revision, next: null, defaultTarget: null };
      if (method === 'models')
        return { kind: 'ready', revision, choices: [], defaultModel: { kind: 'none' }, next: null };
      throw new Error(`unexpected query ${method}`);
    },
  };
  const operations = createSettingsOperations(api);
  operations.mutate = async (_, method, input) => {
    if (method === 'discoverModels') return { kind: 'ready', models: [] };
    assert.equal(method, 'update');
    savedPayloads.push(input.changes.configuration);
    savedConfig = { ...input.changes.configuration };
    revision += 1;
    return {
      kind: 'committed',
      connection: { connectionId: 'connection', revision },
    };
  };
  operations.pendingKnown.set(true);
  const owner = createModelSettings(api, operations, () => true);
  await owner.openConnection({ connectionId: 'connection', revision: 1 });
  assert.equal(owner.supportsRequestCompression(), true);
  assert.equal(owner.editor().requestCompression, true);
  assert.equal(owner.dirty(), false);

  await owner.toggleRequestCompression({ ...owner.action(), enabled: false });
  assert.deepEqual(savedPayloads.at(-1), {
    baseUrl: 'https://chatgpt.com/backend-api/codex',
    requestCompression: 'none',
  });
  assert.equal(owner.editor().requestCompression, false);
  assert.equal(owner.dirty(), false);

  await owner.toggleRequestCompression({ ...owner.action(), enabled: true });
  assert.deepEqual(savedPayloads.at(-1), {
    baseUrl: 'https://chatgpt.com/backend-api/codex',
    requestCompression: 'zstd',
  });
  assert.equal(owner.editor().requestCompression, true);
  assert.equal(owner.dirty(), false);
});
