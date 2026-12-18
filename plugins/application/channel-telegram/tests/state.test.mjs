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
      `,
      loader: 'js',
    }));
    build.onLoad({ filter: /.*/, namespace: 'maka-host-stub' }, () => ({
      contents: 'export const host = {};',
      loader: 'js',
    }));
  },
};

const stateMod = await loadPluginModule('ui/state.ts', { plugins: [nshStubPlugin] });
const VALID_TOKEN = ['123456789', 'AAH_valid_TestToken_1234567890'].join(':');

function okReply(value) {
  return {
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
    providerPackage: 'maka.channel.telegram',
    channelKind: 'telegram',
    enabled: true,
    config: { label: 'My Bot', chatScope: 'private' },
    credentialConfigured: true,
    status: 'connected',
    statusDetail: null,
    updatedAt: 1,
    pairings: [],
    ...overrides,
  };
}

test('load queries channelKind=telegram and strictly filters providerPackage=maka.channel.telegram', async () => {
  const queryCalls = [];
  const settings = {
    async query(method, input) {
      queryCalls.push({ method, input });
      return {
        channels: [
          makeAccount('tg-1'),
          makeAccount('foreign-pkg', { providerPackage: 'community.channel.telegram' }),
          makeAccount('wrong-kind', { channelKind: 'wechat.ilink' }),
        ],
        installations: [{ id: ['bot'], name: 'Bot' }],
      };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 1, generation: 1 });
    },
  };
  const telegram = {
    async query(method) {
      if (method === 'accountProfiles') {
        return {
          profiles: [
            { accountId: 'tg-1', botId: '42', username: 'maka_bot', firstName: 'Maka' },
            { accountId: 'foreign-pkg', botId: '99', username: 'other_bot' },
          ],
        };
      }
      return {};
    },
    async mutation() {
      return okReply({ status: 'applied' });
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram);
  try {
    await store.load(false);
    assert.deepEqual(queryCalls, [{ method: 'channelQuery', input: { channelKind: 'telegram' } }]);
    assert.deepEqual(
      store.accounts().map((a) => a.id),
      ['tg-1'],
    );
    assert.equal(store.profiles()['tg-1']?.username, 'maka_bot');
    assert.equal(store.profiles()['foreign-pkg'], undefined);
  } finally {
    store.dispose();
  }
});

test('submitting new bot atomically saves config + Vault secret via settingsMutation and uses query for testConnection', async () => {
  const accounts = [];
  const secretCalls = [];
  const telegramQueries = [];
  const telegramMutations = [];

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method) {
      throw new Error(`unexpected settings mutation: ${method}`);
    },
  };

  const application = {
    async settingsMutation(endpoint, method, input, secret) {
      secretCalls.push({ endpoint, method, input, secret });
      accounts.push(
        makeAccount(input.id, {
          revision: 1,
          generation: 1,
          config: input.config,
        }),
      );
      return okReply({ kind: 'applied', revision: 1, generation: 1 });
    },
  };

  const telegram = {
    async query(method, input) {
      telegramQueries.push({ method, input });
      if (method === 'testConnection') {
        return { ok: true, botId: '77', username: 'tested_bot', firstName: 'Tested' };
      }
      return { profiles: [] };
    },
    async mutation(method, input) {
      telegramMutations.push({ method, input });
      if (method === 'reconcileNow') {
        return okReply({ activeAccounts: 1 });
      }
      throw new Error(`unexpected telegram mutation: ${method}`);
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram, application);
  try {
    await store.load(false);
    assert.equal(store.hasUnsavedDraft(), false);

    store.labelDraft.set('Work Bot');
    store.tokenDraft.set(VALID_TOKEN);
    store.chatScopeDraft.set('private_and_mentions');
    assert.equal(store.hasUnsavedDraft(), true);

    await store.testFormConnection();
    assert.ok(telegramQueries.some((q) => q.method === 'testConnection'));
    assert.deepEqual(store.formProbe(), {
      kind: 'ok',
      botId: '77',
      username: 'tested_bot',
      firstName: 'Tested',
    });

    const ok = await store.submitForm();
    assert.equal(ok, true);
    assert.equal(store.hasUnsavedDraft(), false);
    assert.equal(store.tokenDraft(), '');

    // Single atomic channelSave with secret attachment; token NEVER in plain config.
    assert.equal(secretCalls.length, 1);
    assert.equal(secretCalls[0].endpoint, 'settings');
    assert.equal(secretCalls[0].method, 'channelSave');
    assert.equal(secretCalls[0].input.credential, 'replace');
    assert.deepEqual(secretCalls[0].input.config, {
      label: 'Work Bot',
      chatScope: 'private_and_mentions',
    });
    assert.equal('botToken' in secretCalls[0].input.config, false);
    assert.equal('token' in secretCalls[0].input.config, false);
    assert.deepEqual(JSON.parse(secretCalls[0].secret), { v: 1, token: VALID_TOKEN });
    assert.equal(telegramMutations[0]?.method, 'reconcileNow');

    // Editing an existing account tracks unsaved changes and discards cleanly.
    store.startEdit(accounts[0]);
    assert.equal(store.hasUnsavedDraft(), false);
    store.labelDraft.set('Renamed Bot');
    assert.equal(store.hasUnsavedDraft(), true);
    store.discardDraft();
    assert.equal(store.hasUnsavedDraft(), false);
    assert.equal(store.editingAccountId(), null);
  } finally {
    store.dispose();
  }
});

test('pairings approval and proactiveEnabled toggle mutate channelPair correctly', async () => {
  const pairCalls = [];
  const acc = makeAccount('tg-pair', {
    pairings: [
      {
        conversationId: '1001',
        senderId: '1001',
        decision: 'pending',
        generation: 1,
        replyDelivered: false,
        proactiveEnabled: false,
        updatedAt: 10,
      },
      {
        conversationId: '2002',
        senderId: '2002',
        decision: 'approved',
        generation: 1,
        replyDelivered: true,
        proactiveEnabled: false,
        updatedAt: 20,
      },
    ],
  });

  const settings = {
    async query() {
      return { channels: [acc], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      if (method === 'channelPair') pairCalls.push(input);
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };
  const telegram = {
    async query() {
      return { profiles: [] };
    },
    async mutation() {
      return okReply({});
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram);
  try {
    await store.load(false);
    assert.equal(store.pendingPairings().length, 1);
    assert.equal(store.reviewedPairings().length, 1);

    await store.decidePairing(acc, acc.pairings[0], 'approved');
    await store.setPairingProactive(acc, acc.pairings[1], true);

    assert.equal(pairCalls[0].decision, 'approved');
    assert.equal(pairCalls[0].senderId, '1001');
    assert.equal(pairCalls[1].decision, 'approved');
    assert.equal(pairCalls[1].proactiveEnabled, true);
    assert.equal(pairCalls[1].senderId, '2002');
  } finally {
    store.dispose();
  }
});

test('editing existing bot keeps Vault token when blank and rotates token atomically via settingsMutation when provided', async () => {
  const settingsMutations = [];
  const secretCalls = [];
  const telegramMutations = [];
  const existing = makeAccount('tg-edit', {
    revision: 3,
    generation: 2,
    enabled: false,
    config: { label: 'Old Name', chatScope: 'private' },
  });

  const settings = {
    async query() {
      return { channels: [existing], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      settingsMutations.push({ method, input });
      return okReply({ kind: 'applied', revision: 4, generation: 3 });
    },
  };
  const application = {
    async settingsMutation(endpoint, method, input, secret) {
      secretCalls.push({ endpoint, method, input, secret });
      return okReply({ kind: 'applied', revision: 5, generation: 4 });
    },
  };
  const telegram = {
    async query() {
      return { profiles: [] };
    },
    async mutation(method, input) {
      telegramMutations.push({ method, input });
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram, application);
  try {
    await store.load(false);
    // Case 1: edit metadata only (blank token) -> credential: 'keep', no secret attachment.
    store.startEdit(existing);
    store.labelDraft.set('New Name');
    const savedMeta = await store.submitForm();
    assert.equal(savedMeta, true);
    assert.equal(settingsMutations[0].input.credential, 'keep');
    assert.equal(settingsMutations[0].input.resetGeneration, false);
    assert.equal(secretCalls.length, 0);
    assert.equal(telegramMutations[0].method, 'reconcileNow');

    // Case 2: rotate token -> atomic settingsMutation channelSave(replace, secret) + reconcileNow.
    store.startEdit(existing);
    store.tokenDraft.set(VALID_TOKEN);
    const savedToken = await store.submitForm();
    assert.equal(savedToken, true);
    assert.equal(secretCalls.length, 1);
    assert.equal(secretCalls[0].input.credential, 'replace');
    assert.equal(secretCalls[0].input.resetGeneration, true);
    assert.deepEqual(JSON.parse(secretCalls[0].secret), { v: 1, token: VALID_TOKEN });
    assert.equal(telegramMutations[1].method, 'reconcileNow');
  } finally {
    store.dispose();
  }
});

test('testFormConnection refuses to send saved Vault token to an unsaved different apiBaseUrl', async () => {
  const telegramQueries = [];
  const existing = makeAccount('tg-host-guard', {
    revision: 1,
    generation: 1,
    config: { label: 'Guard Bot', chatScope: 'private' },
  });

  const settings = {
    async query() {
      return { channels: [existing], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 2, generation: 2 });
    },
  };
  const telegram = {
    async query(method, input) {
      telegramQueries.push({ method, input });
      if (method === 'verifyAccount') {
        return { ok: true, botId: '77', username: 'guard_bot', firstName: 'Guard' };
      }
      return { profiles: [] };
    },
    async mutation() {
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram);
  try {
    await store.load(false);
    store.startEdit(existing);

    // Same persisted endpoint with blank token -> calls verifyAccount without apiBaseUrl.
    await store.testFormConnection();
    const verifyCalls = telegramQueries.filter((q) => q.method === 'verifyAccount');
    assert.equal(verifyCalls.length, 1);
    assert.deepEqual(verifyCalls[0].input, { accountId: 'tg-host-guard', generation: 1 });

    // Changed apiBaseUrl with blank token -> blocked client-side; Vault token never sent to new host.
    store.apiBaseUrlDraft.set('https://attacker.example.com');
    await store.testFormConnection();
    assert.deepEqual(store.formProbe(), {
      kind: 'error',
      messageKey: 'probe.reenterTokenForEndpoint',
    });
    assert.equal(
      telegramQueries.filter((q) => q.method === 'verifyAccount').length,
      1,
      'must not call verifyAccount when apiBaseUrl differs from persisted endpoint',
    );
  } finally {
    store.dispose();
  }
});

test('generateUuid produces valid RFC 4122 v4 UUIDs even when crypto.randomUUID is unavailable', () => {
  const uuidV4Re = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
  assert.match(stateMod.generateUuid(), uuidV4Re);

  const originalCrypto = globalThis.crypto;
  Object.defineProperty(globalThis, 'crypto', {
    value: {
      getRandomValues(arr) {
        for (let i = 0; i < arr.length; i += 1) arr[i] = (i * 37 + 11) & 0xff;
        return arr;
      },
    },
    configurable: true,
  });
  try {
    assert.match(stateMod.generateUuid(), uuidV4Re);
  } finally {
    Object.defineProperty(globalThis, 'crypto', {
      value: originalCrypto,
      configurable: true,
    });
  }

  Object.defineProperty(globalThis, 'crypto', {
    value: undefined,
    configurable: true,
  });
  try {
    assert.match(stateMod.generateUuid(), uuidV4Re);
  } finally {
    Object.defineProperty(globalThis, 'crypto', {
      value: originalCrypto,
      configurable: true,
    });
  }
});

test('canTestForm aligns with Verify button for disabled and unconfigured edited accounts', async () => {
  const disabledAcc = makeAccount('tg-disabled', {
    enabled: false,
    credentialConfigured: true,
  });
  const unconfiguredAcc = makeAccount('tg-no-cred', {
    enabled: true,
    credentialConfigured: false,
  });
  const activeAcc = makeAccount('tg-active', {
    enabled: true,
    credentialConfigured: true,
  });

  const settings = {
    async query() {
      return {
        channels: [disabledAcc, unconfiguredAcc, activeAcc],
        installations: [{ id: ['bot'], name: 'Bot' }],
      };
    },
    async mutation() {
      return okReply({ kind: 'applied', revision: 2, generation: 2 });
    },
  };
  const telegram = {
    async query() {
      return { profiles: [] };
    },
    async mutation() {
      return okReply({ activeAccounts: 1 });
    },
  };

  const store = stateMod.createTelegramSettingsStore(settings, telegram);
  try {
    await store.load(false);

    // New bot form with blank token cannot test.
    assert.equal(store.canTestForm(), false);

    // Editing disabled account with blank token cannot test.
    store.startEdit(disabledAcc);
    assert.equal(store.canTestForm(), false);

    // Typing a new draft token while editing a disabled account enables Test connection.
    store.tokenDraft.set(VALID_TOKEN);
    assert.equal(store.canTestForm(), true);

    // Editing enabled account without saved credential and blank token cannot test.
    store.startEdit(unconfiguredAcc);
    assert.equal(store.canTestForm(), false);

    // Editing enabled + configured account with blank token can test via Vault.
    store.startEdit(activeAcc);
    assert.equal(store.canTestForm(), true);

    // Busy state disables Test connection.
    store.busy.set(true);
    assert.equal(store.canTestForm(), false);
  } finally {
    store.dispose();
  }
});

test('Settings discard guard blocks leaving with unsaved draft and while busy', async () => {
  const discardMod = await loadPluginModule(
    '../../../products/maka/workbench/app/settingsDiscard.ts',
    { plugins: [nshStubPlugin] },
  );
  const store = stateMod.createTelegramSettingsStore(undefined, undefined);
  try {
    const discard = discardMod.createSettingsDiscard(
      () => store.hasUnsavedDraft(),
      () => store.discardDraft(),
    );
    let leftCount = 0;
    const leave = (next) => {
      if (store.busy()) return;
      discard.leave(next);
    };

    // Clean form leaves immediately.
    leave(() => {
      leftCount += 1;
    });
    assert.equal(leftCount, 1);

    // Dirty token draft opens discard confirmation instead of leaving.
    store.tokenDraft.set(VALID_TOKEN);
    leave(() => {
      leftCount += 1;
    });
    assert.equal(leftCount, 1);
    assert.equal(discard.asking(), true);

    // Keeping cancels leave and preserves draft.
    discard.keep();
    assert.equal(discard.asking(), false);
    assert.equal(store.tokenDraft(), VALID_TOKEN);

    // Confirming discard clears draft and invokes leave continuation.
    leave(() => {
      leftCount += 1;
    });
    discard.discard();
    assert.equal(leftCount, 2);
    assert.equal(store.hasUnsavedDraft(), false);

    // Busy state blocks leave altogether.
    store.busy.set(true);
    leave(() => {
      leftCount += 1;
    });
    assert.equal(leftCount, 2);
  } finally {
    store.dispose();
  }
});
