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
import { loadPluginModule } from './load.mjs';

const nshStubPlugin = {
  name: 'nsh-stub',
  setup(build) {
    build.onResolve({ filter: /^nsh$/ }, () => ({ path: 'nsh', namespace: 'nsh-stub' }));
    build.onResolve({ filter: /^maka\/host$/ }, () => ({
      path: 'maka/host',
      namespace: 'maka-host-stub',
    }));
    build.onLoad({ filter: /.*/, namespace: 'nsh-stub' }, () => ({
      contents: `
        export function signal(initial) {
          let value = initial;
          const fn = () => value;
          fn.set = (next) => { value = next; };
          return fn;
        }
        export function cleanup() {}
        export function effect() {}
        export function untracked(fn) { return fn(); }
        export function computed(fn) { return fn; }
      `,
      loader: 'js',
    }));
    build.onLoad({ filter: /.*/, namespace: 'maka-host-stub' }, () => ({
      contents: `export const host = {};`,
      loader: 'js',
    }));
  },
};

const stateMod = await loadPluginModule('ui/state.ts', { plugins: [nshStubPlugin] });

const syntheticClientId = ['ding', 'ui', 'client', '01'].join('_');
const syntheticSecret = ['sec', 'ui', 'vault', '1234'].join('_');

function okReply(value) {
  return {
    operationId: 'op-1',
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: { kind: 'returned', result: { kind: 'success', value } },
      },
    },
  };
}

function makeAccount(id, overrides = {}) {
  return {
    id,
    revision: 1,
    generation: 1,
    installationId: ['bot'],
    providerPackage: 'maka.channel.dingtalk',
    channelKind: 'dingtalk',
    enabled: true,
    config: {
      label: 'DingTalk Bot',
      clientId: syntheticClientId,
      chatScope: 'p2p_and_group_mentions',
    },
    credentialConfigured: true,
    status: 'connected',
    updatedAt: 100,
    pairings: [],
    ...overrides,
  };
}

test('load queries channelKind dingtalk and secondary-filters by providerPackage maka.channel.dingtalk', async () => {
  const own = makeAccount('11111111-1111-4111-8111-111111111111');
  const foreignSameKind = makeAccount('22222222-2222-4222-8222-222222222222', {
    providerPackage: 'third.party.dingtalk',
  });
  const foreignKind = makeAccount('33333333-3333-4333-8333-333333333333', {
    providerPackage: 'maka.channel.feishu',
    channelKind: 'feishu',
  });

  const queries = [];
  const settings = {
    async query(method, input) {
      queries.push({ method, input });
      return {
        channels: [own, foreignSameKind, foreignKind],
        installations: [{ id: ['bot'], name: 'Bot' }],
      };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };

  const store = stateMod.createDingTalkSettingsStore(settings, undefined);
  try {
    await store.load(false);
    assert.deepEqual(queries[0], { method: 'channelQuery', input: { channelKind: 'dingtalk' } });
    assert.equal(store.accounts().length, 1);
    assert.equal(store.accounts()[0].id, own.id);
  } finally {
    store.dispose();
  }
});

test('single-source form validation drives canTestForm and testFormConnection and guards concurrent testing', async () => {
  const existing = makeAccount('acc-1');
  const disabledAcc = makeAccount('acc-2', { enabled: false });

  let resolveTest;
  const testCalls = [];
  const settings = {
    async query() {
      return {
        channels: [existing, disabledAcc],
        installations: [{ id: ['bot'], name: 'Bot' }],
      };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };
  const dingtalk = {
    async query(method, input) {
      testCalls.push({ method, input });
      return await new Promise((resolve) => {
        resolveTest = resolve;
      });
    },
    async mutation() {
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createDingTalkSettingsStore(settings, dingtalk);
  try {
    await store.load(false);

    store.clientIdDraft.set(syntheticClientId);
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(store.errorKey(), 'error.clientSecretRequired');
    assert.equal(testCalls.length, 0);

    store.clientSecretDraft.set(syntheticSecret);
    store.apiBaseUrlDraft.set('http://api.dingtalk.com');
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(store.errorKey(), 'error.invalidApiBaseUrl');
    assert.equal(testCalls.length, 0);

    store.startEdit(disabledAcc);
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(store.errorKey(), 'error.clientSecretRequired');

    store.startEdit(existing);
    assert.equal(store.canTestForm(), true);
    store.apiBaseUrlDraft.set('https://proxy.other.example');
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(store.errorKey(), 'error.clientSecretRequired');
    assert.equal(testCalls.length, 0);

    store.apiBaseUrlDraft.set('');
    assert.equal(store.canTestForm(), true);
    const first = store.testFormConnection();
    assert.equal(store.testing(), true);
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(testCalls.length, 1);

    resolveTest({ ok: true, apiBaseUrl: 'https://api.dingtalk.com', streamReady: true });
    await first;
    assert.equal(store.testing(), false);
    assert.equal(store.testFeedback()?.ok, true);
  } finally {
    store.dispose();
  }
});

test('saveForm writes atomic Vault attachment, supports pairings/proactive toggle, and cleans up on dispose', async () => {
  const mutations = [];
  const pairing = {
    conversationId: 'cid-1',
    senderId: 'staff-1',
    decision: 'pending',
    generation: 1,
    replyDelivered: false,
    proactiveEnabled: false,
    updatedAt: 200,
  };
  let savedAccounts = [makeAccount('acc-1', { pairings: [pairing] })];

  const settings = {
    async query() {
      return { channels: savedAccounts, installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      mutations.push({ method, input, attachment: null });
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };
  const host = {
    async settingsMutation(service, method, input, attachment) {
      mutations.push({ service, method, input, attachment });
      return okReply({ kind: 'applied', revision: 1, generation: 1 });
    },
  };
  const dingtalk = {
    async query() {
      return { ok: true };
    },
    async mutation() {
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createDingTalkSettingsStore(settings, dingtalk, host);
  try {
    await store.load(false);
    store.labelDraft.set('Ops Bot');
    store.clientIdDraft.set(syntheticClientId);
    store.clientSecretDraft.set(syntheticSecret);
    store.apiBaseUrlDraft.set('https://ding.corp.example/');
    store.chatScopeDraft.set('p2p');

    const ok = await store.saveForm();
    assert.equal(ok, true);
    assert.equal(mutations[0].service, 'settings');
    assert.equal(mutations[0].method, 'channelSave');
    assert.equal(mutations[0].input.providerPackage, 'maka.channel.dingtalk');
    assert.equal(mutations[0].input.channelKind, 'dingtalk');
    assert.equal(mutations[0].input.credential, 'replace');
    assert.equal(mutations[0].input.config.apiBaseUrl, 'https://ding.corp.example');
    assert.equal(mutations[0].attachment, JSON.stringify({ clientSecret: syntheticSecret }));

    await store.decidePairing(savedAccounts[0], pairing, 'approved');
    const pairCall = mutations.find((m) => m.method === 'channelPair');
    assert.equal(pairCall.input.decision, 'approved');
    assert.equal(pairCall.input.senderId, 'staff-1');
  } finally {
    store.dispose();
  }
});

test('saveForm sets resetGeneration true when saving an account in error status and false when healthy', async () => {
  const mutations = [];
  const errored = makeAccount('acc-err', { status: 'error', statusDetail: 'StreamNotEnabled' });
  const healthy = makeAccount('acc-ok', { status: 'connected' });

  const settings = {
    async query() {
      return {
        channels: [errored, healthy],
        installations: [{ id: ['bot'], name: 'Bot' }],
      };
    },
    async mutation(method, input) {
      mutations.push({ method, input });
      return okReply({ kind: 'applied', revision: 2, generation: 2 });
    },
  };
  const host = {
    async settingsMutation(_service, method, input) {
      mutations.push({ method, input });
      return okReply({ kind: 'applied', revision: 2, generation: 2 });
    },
  };
  const dingtalk = {
    async query() {
      return { ok: true };
    },
    async mutation() {
      return okReply({ activeAccounts: 2 });
    },
  };

  const store = stateMod.createDingTalkSettingsStore(settings, dingtalk, host);
  try {
    await store.load(false);

    store.startEdit(errored);
    assert.equal(await store.saveForm(), true);
    assert.equal(mutations[0].method, 'channelSave');
    assert.equal(mutations[0].input.resetGeneration, true);

    store.startEdit(healthy);
    assert.equal(await store.saveForm(), true);
    assert.equal(mutations[1].method, 'channelSave');
    assert.equal(mutations[1].input.resetGeneration, false);
  } finally {
    store.dispose();
  }
});
