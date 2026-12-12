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
        export function computed(fn) { return fn(); }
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
const proto = await loadPluginModule('protocol.ts');

const syntheticBotToken = (tag = '1') => ['synthetic', 'slack', 'bot', tag].join('-');
const syntheticAppToken = (tag = '1') => ['synthetic', 'slack', 'app', tag].join('-');

function makeAppliedReply(revision = 1, generation = 1) {
  return {
    reply: {
      receipt: {
        kind: 'recorded',
        outcome: {
          kind: 'returned',
          result: { kind: 'success', value: { kind: 'applied', revision, generation } },
        },
      },
    },
  };
}

function makeAccount(overrides = {}) {
  return {
    id: 'acc-slack-1',
    revision: 2,
    generation: 1,
    installationId: ['bot-1'],
    providerPackage: 'maka.channel.slack',
    channelKind: 'slack',
    enabled: true,
    config: {
      label: 'Engineering',
      chatScope: 'dm',
    },
    credentialConfigured: true,
    status: 'connected',
    statusDetail: null,
    updatedAt: 1000,
    pairings: [],
    ...overrides,
  };
}

function createHarness(accounts = [makeAccount()]) {
  const calls = {
    settingsQueries: [],
    settingsMutations: [],
    hostMutations: [],
    slackQueries: [],
    slackMutations: [],
  };
  let testResolver = null;
  const settings = {
    async query(method, input) {
      calls.settingsQueries.push({ method, input });
      return {
        channels: [
          ...accounts,
          {
            ...makeAccount({ id: 'other-discord' }),
            providerPackage: 'maka.channel.discord',
            channelKind: 'discord',
          },
        ],
        installations: [{ id: ['bot-1'], name: 'Default Bot' }],
      };
    },
    async mutation(method, input) {
      calls.settingsMutations.push({ method, input });
      return makeAppliedReply();
    },
  };
  const host = {
    async settingsMutation(service, method, input, secret) {
      calls.hostMutations.push({ service, method, input, secret });
      return makeAppliedReply();
    },
  };
  const slack = {
    async query(method, input) {
      calls.slackQueries.push({ method, input });
      if (method === 'accountProfiles') {
        return {
          profiles: [
            {
              accountId: 'acc-slack-1',
              botUserId: 'U_BOT_1',
              botName: 'maka-bot',
              teamName: 'Acme Corp',
              teamId: 'T1',
            },
          ],
        };
      }
      if (method === 'testConnection') {
        if (testResolver) {
          return await new Promise((resolve) => {
            testResolver(resolve);
          });
        }
        return {
          ok: true,
          botName: 'maka-bot',
          botUserId: 'U_BOT_1',
          teamName: 'Acme Corp',
          apiBaseUrl: 'https://slack.com/api',
        };
      }
      return {};
    },
    async mutation(method, input) {
      calls.slackMutations.push({ method, input });
      return { activeAccounts: accounts.length };
    },
  };
  const store = stateMod.createSlackSettingsStore(settings, slack, host);
  return {
    store,
    calls,
    setTestGate(fn) {
      testResolver = fn;
    },
  };
}

test('validateFormTestRequest is single source of truth for canTestForm and testFormConnection with cross-origin protection', async () => {
  const { store, calls } = createHarness([
    makeAccount({ id: 'acc-enabled', enabled: true, credentialConfigured: true }),
    makeAccount({ id: 'acc-disabled', enabled: false, credentialConfigured: true }),
  ]);
  await store.load(false);

  // Blank new form cannot test
  assert.equal(store.canTestForm(), false);
  assert.equal(store.validateFormTestRequest().ok, false);

  // Single token only is rejected
  store.botTokenDraft.set(syntheticBotToken('only'));
  assert.equal(store.canTestForm(), false);
  await store.testFormConnection();
  assert.equal(store.errorKey(), 'error.bothTokensRequired');
  assert.equal(calls.slackQueries.filter((q) => q.method === 'testConnection').length, 0);

  // Both tokens allow testing
  store.appTokenDraft.set(syntheticAppToken('pair'));
  assert.equal(store.canTestForm(), true);
  await store.testFormConnection();
  assert.equal(store.errorKey(), null);
  assert.equal(store.testFeedback()?.ok, true);
  assert.equal(store.testFeedback()?.teamName, 'Acme Corp');

  // Editing disabled account with blank tokens is blocked
  store.startEdit(store.accounts().find((a) => a.id === 'acc-disabled'));
  assert.equal(store.canTestForm(), false);
  await store.testFormConnection();
  assert.equal(store.errorKey(), 'error.tokensRequired');

  // Editing enabled account with unchanged apiBaseUrl allows Vault test
  store.startEdit(store.accounts().find((a) => a.id === 'acc-enabled'));
  assert.equal(store.canTestForm(), true);

  // Modifying apiBaseUrl blocks Vault test until both tokens are re-entered (cross-origin protection)
  store.apiBaseUrlDraft.set('https://evil.example.com/api');
  assert.equal(store.canTestForm(), false);
  await store.testFormConnection();
  assert.equal(store.errorKey(), 'error.tokensRequiredForOverride');
  assert.equal(calls.slackQueries.filter((q) => q.method === 'testConnection').length, 1);

  // Re-entering both tokens allows testing custom endpoint
  store.botTokenDraft.set(syntheticBotToken('custom'));
  store.appTokenDraft.set(syntheticAppToken('custom'));
  assert.equal(store.canTestForm(), true);
  await store.testFormConnection();
  assert.equal(calls.slackQueries.filter((q) => q.method === 'testConnection').length, 2);

  store.dispose();
});

test('testFormConnection blocks re-entry while testing and saveForm writes dual Vault credentials atomically', async () => {
  const { store, calls, setTestGate } = createHarness([]);
  await store.load(false);

  const bot = syntheticBotToken('save');
  const app = syntheticAppToken('save');
  store.labelDraft.set('Primary Workspace');
  store.botTokenDraft.set(bot);
  store.appTokenDraft.set(app);
  store.chatScopeDraft.set('dm_and_mentions');

  let releaseTest = null;
  setTestGate((resolve) => {
    releaseTest = () =>
      resolve({
        ok: true,
        botName: 'maka-bot',
        teamName: 'Acme',
        apiBaseUrl: 'https://slack.com/api',
      });
  });

  const first = store.testFormConnection();
  assert.equal(store.testing(), true);
  assert.equal(store.canTestForm(), false);
  // Concurrent call is dropped cleanly
  await store.testFormConnection();
  assert.equal(calls.slackQueries.filter((q) => q.method === 'testConnection').length, 1);
  releaseTest();
  await first;
  setTestGate(null);
  assert.equal(store.testing(), false);

  const saved = await store.saveForm();
  assert.equal(saved, true);
  assert.equal(calls.hostMutations.length, 1);
  const mut = calls.hostMutations[0];
  assert.equal(mut.method, 'channelSave');
  assert.equal(mut.input.providerPackage, 'maka.channel.slack');
  assert.equal(mut.input.channelKind, 'slack');
  assert.equal(mut.input.credential, 'replace');
  assert.deepEqual(proto.parseSlackCredentials(mut.secret), { botToken: bot, appToken: app });
  // Plaintext tokens MUST NOT appear in input config JSON
  const inputJson = JSON.stringify(mut.input);
  assert.ok(!inputJson.includes(bot));
  assert.ok(!inputJson.includes(app));
  assert.equal(calls.slackMutations.filter((m) => m.method === 'reconcileNow').length, 1);

  store.dispose();
});

test('saveForm rejects partial single-token rotation when editing existing account', async () => {
  const { store, calls } = createHarness([makeAccount()]);
  await store.load(false);
  store.startEdit(store.accounts()[0]);
  store.botTokenDraft.set(syntheticBotToken('partial'));
  const ok = await store.saveForm();
  assert.equal(ok, false);
  assert.equal(store.errorKey(), 'error.bothTokensRequired');
  assert.equal(calls.hostMutations.length, 0);
  store.dispose();
});

test('pairing approval, proactive toggle, and unsaved navigation guard work cleanly', async () => {
  const pending = {
    conversationId: 'D100',
    senderId: 'U_USER_1',
    decision: 'pending',
    generation: 1,
    replyDelivered: false,
    proactiveEnabled: false,
    updatedAt: 2000,
  };
  const approved = {
    conversationId: 'D200',
    senderId: 'U_USER_2',
    decision: 'approved',
    generation: 1,
    replyDelivered: true,
    proactiveEnabled: false,
    updatedAt: 1500,
  };
  const { store, calls } = createHarness([makeAccount({ pairings: [pending, approved] })]);
  await store.load(false);
  assert.equal(store.pendingPairings().length, 1);
  assert.equal(store.reviewedPairings().length, 1);

  await store.decidePairing(store.accounts()[0], pending, 'approved');
  await store.setPairingProactive(store.accounts()[0], approved, true);
  assert.equal(calls.settingsMutations.length, 2);
  assert.equal(calls.settingsMutations[0].method, 'channelPair');
  assert.equal(calls.settingsMutations[0].input.decision, 'approved');
  assert.equal(calls.settingsMutations[1].input.proactiveEnabled, true);

  let attached = null;
  const nav = stateMod.attachSlackSettingsNavigation(
    {
      settings: {
        attach(entry) {
          attached = entry;
          return () => {
            attached = null;
          };
        },
      },
    },
    store,
    () => 'Slack',
  );
  store.labelDraft.set('Unsaved');
  assert.equal(store.isDirty(), true);
  let left = false;
  attached.leave(() => {
    left = true;
  });
  assert.equal(left, false);
  assert.equal(nav.discard.asking(), true);
  nav.discard.discard();
  assert.equal(left, true);
  assert.equal(store.isDirty(), false);
  nav.detach();
  store.dispose();
});

test('saveForm sets resetGeneration true when saving an errored account so fatal workers restart cleanly', async () => {
  const { store, calls } = createHarness([
    makeAccount({ id: 'acc-err', status: 'error', statusDetail: 'slack_auth_error:missing_scope' }),
    makeAccount({ id: 'acc-ok', status: 'connected' }),
  ]);
  await store.load(false);

  store.startEdit(store.accounts().find((a) => a.id === 'acc-err'));
  assert.equal(await store.saveForm(), true);
  assert.equal(calls.hostMutations[0].input.resetGeneration, true);

  store.startEdit(store.accounts().find((a) => a.id === 'acc-ok'));
  assert.equal(await store.saveForm(), true);
  assert.equal(calls.hostMutations[1].input.resetGeneration, false);

  store.dispose();
});
