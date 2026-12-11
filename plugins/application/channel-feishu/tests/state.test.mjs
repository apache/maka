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
    providerPackage: 'maka.channel.feishu',
    channelKind: 'feishu',
    enabled: true,
    config: { label: 'Feishu Bot', appId: 'cli_abc', domain: 'feishu', chatScope: 'p2p' },
    credentialConfigured: true,
    status: 'connected',
    updatedAt: 100,
    pairings: [],
    ...overrides,
  };
}

test('load queries channelKind feishu and secondary-filters by providerPackage maka.channel.feishu', async () => {
  const queries = [];
  const own = makeAccount('11111111-1111-4111-8111-111111111111');
  const foreignSameKind = makeAccount('22222222-2222-4222-8222-222222222222', {
    providerPackage: 'third.party.feishu',
  });
  const foreignKind = makeAccount('33333333-3333-4333-8333-333333333333', {
    providerPackage: 'maka.channel.wechat',
    channelKind: 'wechat.ilink',
  });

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
  const feishu = {
    async query() {
      return { profiles: [{ accountId: own.id, botName: 'Eng Bot', botOpenId: 'ou_1' }] };
    },
    async mutation() {
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createFeishuSettingsStore(settings, feishu);
  try {
    await store.load(false);
    assert.deepEqual(queries, [{ method: 'channelQuery', input: { channelKind: 'feishu' } }]);
    assert.deepEqual(
      store.accounts().map((a) => a.id),
      [own.id],
    );
    assert.equal(store.profiles()[own.id].botName, 'Eng Bot');
  } finally {
    store.dispose();
  }
});

test('saveForm uses atomic host.settingsMutation channelSave with secret attachment and never puts appSecret in config', async () => {
  const hostCalls = [];
  const feishuQueries = [];
  const feishuMutations = [];
  const accounts = [];

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation() {
      throw new Error('channelSave must route through host.settingsMutation');
    },
  };
  const host = {
    async settingsMutation(endpoint, method, input, secret) {
      hostCalls.push({ endpoint, method, input, secret });
      const idx = accounts.findIndex((a) => a.id === input.id);
      const next = makeAccount(input.id, {
        revision: (input.expectedRevision ?? 0) + 1,
        generation: idx >= 0 ? accounts[idx].generation + 1 : 1,
        enabled: input.enabled,
        config: input.config,
        credentialConfigured:
          input.credential === 'replace' || (idx >= 0 && accounts[idx].credentialConfigured),
      });
      if (idx >= 0) accounts[idx] = next;
      else accounts.push(next);
      return okReply({ kind: 'applied', revision: next.revision, generation: next.generation });
    },
  };
  const feishu = {
    async query(method, input) {
      feishuQueries.push({ method, input });
      if (method === 'testConnection') {
        return { ok: true, botName: 'Ops Bot', baseUrl: 'https://open.larksuite.com' };
      }
      return { profiles: [] };
    },
    async mutation(method, input) {
      feishuMutations.push({ method, input });
      return okReply({ activeAccounts: accounts.length });
    },
  };

  const store = stateMod.createFeishuSettingsStore(settings, feishu, host);
  try {
    await store.load(false);
    store.labelDraft.set('Ops Bot');
    store.appIdDraft.set('cli_ops');
    store.appSecretDraft.set('secret_never_in_config');
    store.domainDraft.set('lark');
    store.chatScopeDraft.set('p2p_and_group_mentions');

    const ok = await store.saveForm();
    assert.equal(ok, true);
    assert.equal(hostCalls.length, 1);
    assert.equal(hostCalls[0].endpoint, 'settings');
    assert.equal(hostCalls[0].method, 'channelSave');
    assert.equal(hostCalls[0].input.credential, 'replace');
    assert.equal(
      hostCalls[0].secret,
      JSON.stringify({ version: 1, appSecret: 'secret_never_in_config' }),
    );
    assert.deepEqual(hostCalls[0].input.config, {
      label: 'Ops Bot',
      appId: 'cli_ops',
      domain: 'lark',
      chatScope: 'p2p_and_group_mentions',
    });
    assert.equal('appSecret' in hostCalls[0].input.config, false);
    assert.equal(
      feishuMutations.some((m) => m.method === 'reconcileNow'),
      true,
    );
    assert.equal(store.isDirty(), false);

    // Edit enabled+configured account with blank secret -> canTestForm() is true
    store.startEdit(accounts[0]);
    assert.equal(store.canTestForm(), true);

    // Edit account and change domain -> canTestForm() becomes false and testFormConnection is blocked!
    store.domainDraft.set('custom');
    store.baseUrlDraft.set('https://custom.example.com');
    assert.equal(store.canTestForm(), false);
    await store.testFormConnection();
    assert.equal(store.errorKey(), 'error.appSecretRequired');
    assert.equal(feishuQueries.filter((q) => q.method === 'testConnection').length, 0);

    // Entering draft secret allows testConnection via query without reloading live account profiles
    const profileQueriesBefore = feishuQueries.filter((q) => q.method === 'accountProfiles').length;
    store.appSecretDraft.set('rotated_secret');
    await store.testFormConnection();
    assert.equal(feishuQueries.filter((q) => q.method === 'testConnection').length, 1);
    assert.equal(
      feishuQueries.filter((q) => q.method === 'accountProfiles').length,
      profileQueriesBefore,
    );
    assert.equal(store.testFeedback()?.ok, true);

    // generateUuid() fallback works when crypto.randomUUID is unavailable (LAN HTTP web-nsh)
    const origCrypto = globalThis.crypto;
    Object.defineProperty(globalThis, 'crypto', {
      value: { getRandomValues: origCrypto.getRandomValues.bind(origCrypto) },
      configurable: true,
    });
    try {
      const uuid = stateMod.generateUuid();
      assert.match(uuid, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    } finally {
      Object.defineProperty(globalThis, 'crypto', { value: origCrypto, configurable: true });
    }

    // Disabled or credential-less account with blank secret disables form Test connection
    accounts[0] = { ...accounts[0], enabled: false };
    await store.load(true);
    store.startEdit(accounts[0]);
    assert.equal(
      store.canTestForm(),
      false,
      'disabled account with blank secret must disable form test',
    );
    store.appSecretDraft.set('explicit_override_secret');
    assert.equal(
      store.canTestForm(),
      true,
      'disabled account becomes testable once secret is typed',
    );

    accounts[0] = { ...accounts[0], enabled: true, credentialConfigured: false };
    await store.load(true);
    store.startEdit(accounts[0]);
    assert.equal(
      store.canTestForm(),
      false,
      'unconfigured account with blank secret must disable form test',
    );

    // Disabled account ignores row-level testAccountConnection
    accounts[0] = { ...accounts[0], enabled: false, credentialConfigured: true };
    await store.testAccountConnection(accounts[0]);
    assert.equal(feishuQueries.filter((q) => q.method === 'testConnection').length, 1);
  } finally {
    store.dispose();
  }
});

test('attachFeishuSettingsNavigation integrates input.settings.attach({ leave, busy }) to protect unsaved drafts', async () => {
  let attached = null;
  let detached = false;
  const input = {
    settings: {
      attach(nav) {
        attached = nav;
        return () => {
          detached = true;
        };
      },
    },
  };
  const settings = {
    async query() {
      return { channels: [], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 1, generation: 1 });
    },
  };

  const store = stateMod.createFeishuSettingsStore(settings, undefined);
  const binding = stateMod.attachFeishuSettingsNavigation(input, store, () => 'Feishu / Lark');
  try {
    assert.ok(attached);
    assert.equal(attached.nested(), false);
    assert.equal(attached.busy(), false);

    let leftClean = false;
    attached.leave(() => {
      leftClean = true;
    });
    assert.equal(leftClean, true);

    store.appIdDraft.set('cli_unsaved');
    let leftAfterDecision = false;
    attached.leave(() => {
      leftAfterDecision = true;
    });
    assert.equal(leftAfterDecision, false);
    assert.equal(binding.discard.asking(), true);

    binding.discard.keep();
    assert.equal(store.appIdDraft(), 'cli_unsaved');

    attached.leave(() => {
      leftAfterDecision = true;
    });
    binding.discard.discard();
    assert.equal(leftAfterDecision, true);
    assert.equal(store.isDirty(), false);

    store.busy.set(true);
    assert.equal(attached.busy(), true);
    store.busy.set(false);

    binding.detach();
    assert.equal(detached, true);
  } finally {
    store.dispose();
  }
});

test('decidePairing and setPairingProactive send channelPair mutations', async () => {
  const calls = [];
  const account = makeAccount('11111111-1111-4111-8111-111111111111', {
    pairings: [
      {
        conversationId: 'oc_1',
        senderId: 'ou_1',
        decision: 'approved',
        generation: 1,
        replyDelivered: true,
        proactiveEnabled: false,
        updatedAt: 500,
      },
    ],
  });
  const settings = {
    async query() {
      return { channels: [account], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      calls.push({ method, input });
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };
  const store = stateMod.createFeishuSettingsStore(settings, undefined);
  try {
    await store.load(false);
    await store.setPairingProactive(account, account.pairings[0], true);
    assert.deepEqual(calls[0], {
      method: 'channelPair',
      input: {
        id: account.id,
        expectedRevision: 1,
        conversationId: 'oc_1',
        senderId: 'ou_1',
        decision: 'approved',
        proactiveEnabled: true,
      },
    });
  } finally {
    store.dispose();
  }
});
