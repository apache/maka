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
        export const Clipboard = {
          async writeText() {},
        };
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
    providerPackage: 'maka.channel.wechat',
    channelKind: 'wechat.ilink',
    enabled: true,
    config: {},
    credentialConfigured: false,
    status: 'awaiting_login',
    statusDetail: null,
    updatedAt: 1,
    pairings: [],
    ...overrides,
  };
}

test('QR confirmation closes panel, skips post-confirm channelSave, and exposes botId via accountProfiles', async () => {
  const accounts = [];
  const settingsMutations = [];
  const wechatMutations = [];
  const profiles = [];

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      settingsMutations.push({ method, input });
      if (method === 'channelSave') {
        accounts.push(
          makeAccount(input.id, {
            revision: 1,
            generation: 1,
            config: input.config,
          }),
        );
        return okReply({ kind: 'applied', revision: 1, generation: 1 });
      }
      throw new Error(`unexpected settings mutation: ${method}`);
    },
  };

  const expiresAt = Date.now() + 120_000;
  let resolvePoll;
  const pollStarted = new Promise((resolve) => {
    resolvePoll = resolve;
  });

  const wechat = {
    async query(method) {
      if (method === 'accountProfiles') return { profiles: [...profiles] };
      return {};
    },
    async mutation(method, input) {
      wechatMutations.push({ method, input });
      if (method === 'startQrLogin') {
        return okReply({
          loginId: 'login-confirm-1',
          qrContent: 'data:image/png;base64,iVBORw0KGgo=',
          expiresAt,
        });
      }
      if (method === 'pollQrLogin') {
        const created = accounts[0];
        created.credentialConfigured = true;
        created.status = 'connected';
        profiles.push({ accountId: created.id, botId: 'bot-live-42' });
        resolvePoll();
        return okReply({
          status: 'confirmed',
          accountId: created.id,
          generation: 1,
          botId: 'bot-live-42',
          userId: 'wx-owner-1',
          baseUrl: 'https://ilinkai.weixin.qq.com',
        });
      }
      throw new Error(`unexpected wechat mutation: ${method}`);
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    await store.load(false);
    store.labelDraft.set('Work WeChat');
    await store.startNewAccountLogin();
    await pollStarted;
    await new Promise((r) => setTimeout(r, 20));

    assert.equal(store.qrFlow().status, 'idle', 'QR panel must auto-close after confirmation');
    assert.equal(store.labelDraft(), '', 'new draft label must clear after confirmation');
    assert.equal(
      settingsMutations.filter((c) => c.method === 'channelSave').length,
      1,
      'confirmation must not trigger a second channelSave that bumps generation',
    );
    assert.deepEqual(settingsMutations[0].input.config, { label: 'Work WeChat' });
    assert.equal(
      wechatMutations.some((c) => c.method === 'reconcileNow'),
      false,
      'Host already reconciles on confirmation without redundant UI reconcileNow',
    );
    assert.equal(stateMod.accountBotId(accounts[0], store.botIds()), 'bot-live-42');
  } finally {
    store.dispose();
  }
});

test('remounting after login succeeded while unmounted clears QR flow instead of polling stale loginId', async () => {
  const accounts = [];
  let pollCalls = 0;
  let finishInFlightPoll;

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      if (method === 'channelSave') {
        accounts.push(makeAccount(input.id, { revision: 1, generation: 1, config: input.config }));
        return okReply({ kind: 'applied', revision: 1, generation: 1 });
      }
      return okReply({ kind: 'applied', revision: 2, generation: 1 });
    },
  };

  const expiresAt = Date.now() + 120_000;
  const wechat = {
    async query(method) {
      if (method === 'accountProfiles') return { profiles: [] };
      return {};
    },
    async mutation(method) {
      if (method === 'startQrLogin') {
        return okReply({
          loginId: 'login-tab-switch',
          qrContent: 'data:image/png;base64,iVBORw0KGgo=',
          expiresAt,
        });
      }
      if (method === 'pollQrLogin') {
        pollCalls += 1;
        if (pollCalls === 1) {
          return await new Promise((resolve) => {
            finishInFlightPoll = resolve;
          });
        }
        return okReply({ status: 'not_found' });
      }
      return okReply({ cancelled: true });
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    store.mount();
    await store.load(false);
    await store.startNewAccountLogin();
    assert.equal(store.qrFlow().status, 'waiting');
    assert.equal(pollCalls, 1);

    // User switches away while 28s pollQrLogin is still in flight.
    store.unmount();

    // Host confirms login in background and writes Vault credential.
    accounts[0].credentialConfigured = true;
    accounts[0].status = 'connected';
    finishInFlightPoll(
      okReply({
        status: 'confirmed',
        accountId: accounts[0].id,
        generation: 1,
        botId: 'bot-bg-9',
        userId: 'u-bg',
        baseUrl: 'https://ilinkai.weixin.qq.com',
      }),
    );
    await new Promise((r) => setTimeout(r, 15));

    // User returns to Settings page: mount() must detect credentialConfigured and clear QR flow.
    store.mount();
    await new Promise((r) => setTimeout(r, 30));

    assert.equal(store.qrFlow().status, 'idle');
    assert.equal(pollCalls, 1, 'remount must not re-poll deleted loginId');
    assert.equal(store.errorKey(), null);
  } finally {
    store.dispose();
  }
});

test('cancelling while startQrLogin is in-flight cancels late loginId and failed start cleans up draft', async () => {
  const accounts = [];
  const wechatCalls = [];
  const removedIds = [];
  let resolveStart;

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      if (method === 'channelSave') {
        accounts.push(makeAccount(input.id, { revision: 1, generation: 1 }));
        return okReply({ kind: 'applied', revision: 1, generation: 1 });
      }
      if (method === 'channelRemove') {
        removedIds.push(input.id);
        const idx = accounts.findIndex((a) => a.id === input.id);
        if (idx !== -1) accounts.splice(idx, 1);
        return okReply({ kind: 'applied', revision: 2, generation: 1 });
      }
      throw new Error(`unexpected settings mutation: ${method}`);
    },
  };

  let failNextStart = false;
  const wechat = {
    async query() {
      return { profiles: [] };
    },
    async mutation(method, input) {
      wechatCalls.push({ method, input });
      if (method === 'startQrLogin') {
        if (failNextStart) throw new Error('ilink_qr_start_failed');
        return await new Promise((resolve) => {
          resolveStart = resolve;
        });
      }
      return okReply({ cancelled: true });
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    await store.load(false);
    const startPromise = store.startNewAccountLogin();
    while (!resolveStart) {
      await new Promise((r) => setTimeout(r, 5));
    }
    assert.equal(store.qrFlow().status, 'loading');

    await store.cancelQrLogin();
    assert.equal(store.qrFlow().status, 'idle');

    resolveStart(
      okReply({
        loginId: 'late-login-1',
        qrContent: 'https://login.weixin.qq.com/l/late',
        expiresAt: Date.now() + 60_000,
      }),
    );
    await startPromise;

    assert.equal(store.qrFlow().status, 'idle');
    assert.ok(
      wechatCalls.some((c) => c.method === 'cancelQrLogin' && c.input.loginId === 'late-login-1'),
      'late loginId must be cancelled on Host',
    );
    assert.equal(accounts.length, 0);

    // Failed startQrLogin must also delete the empty draft row.
    failNextStart = true;
    await store.startNewAccountLogin();
    assert.equal(store.qrFlow().status, 'idle');
    assert.equal(store.errorKey(), 'error.qrStartFailed');
    assert.equal(accounts.length, 0);
    assert.ok(removedIds.length >= 2);
  } finally {
    store.dispose();
  }
});

test('reloginAccount starts from default endpoint, cancels active QR defensively, and unmount clears timers', async () => {
  const existingAcc = makeAccount('11111111-1111-4111-8111-111111111111', {
    revision: 2,
    generation: 2,
    credentialConfigured: true,
    status: 'connected',
    config: { baseUrl: 'https://legacy-custom.weixin.qq.com' },
  });
  const accounts = [existingAcc];
  const wechatCalls = [];
  let startCount = 0;
  let pollCount = 0;

  const settings = {
    async query() {
      return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      if (method === 'channelSave') {
        accounts.push(makeAccount(input.id, { revision: 1, generation: 1 }));
        return okReply({ kind: 'applied', revision: 1, generation: 1 });
      }
      if (method === 'channelRemove') {
        const idx = accounts.findIndex((a) => a.id === input.id);
        if (idx !== -1) accounts.splice(idx, 1);
        return okReply({ kind: 'applied', revision: 2, generation: 1 });
      }
      if (method === 'channelBumpGeneration') {
        existingAcc.revision += 1;
        existingAcc.generation += 1;
        return okReply({
          kind: 'applied',
          revision: existingAcc.revision,
          generation: existingAcc.generation,
        });
      }
      throw new Error(`unexpected settings mutation: ${method}`);
    },
  };

  const expiresAt = Date.now() + 120_000;
  const wechat = {
    async query() {
      return { profiles: [] };
    },
    async mutation(method, input) {
      wechatCalls.push({ method, input });
      if (method === 'startQrLogin') {
        startCount += 1;
        return okReply({
          loginId: `login-${startCount}`,
          qrContent: 'data:image/png;base64,iVBORw0KGgo=',
          expiresAt,
        });
      }
      if (method === 'pollQrLogin') {
        pollCount += 1;
        return okReply({ status: 'waiting', expiresAt });
      }
      return okReply({ cancelled: true });
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    store.mount();
    await store.load(false);
    await store.startNewAccountLogin();
    assert.equal(store.qrFlow().loginId, 'login-1');

    await store.reloginAccount(existingAcc);
    const reloginStart = wechatCalls.find(
      (c) => c.method === 'startQrLogin' && c.input.accountId === existingAcc.id,
    );
    assert.equal(reloginStart.input.baseUrl, 'https://ilinkai.weixin.qq.com');
    assert.ok(
      wechatCalls.some((c) => c.method === 'cancelQrLogin' && c.input.loginId === 'login-1'),
    );
    assert.equal(store.qrFlow().loginId, 'login-2');

    await store.copyQrLink('https://login.weixin.qq.com/l/test');
    assert.equal(store.copiedLink(), true);

    store.unmount();
    assert.equal(store.copiedLink(), false);
    const pollsAtUnmount = pollCount;
    await new Promise((r) => setTimeout(r, 1050));
    assert.equal(pollCount, pollsAtUnmount);
  } finally {
    store.dispose();
  }
});

test('setPairingProactive toggles an approved pairing through channelPair and ignores other decisions', async () => {
  const approved = {
    conversationId: 'conv-1',
    senderId: 'sender-1',
    decision: 'approved',
    generation: 1,
    replyDelivered: true,
    proactiveEnabled: false,
    updatedAt: 1,
  };
  const denied = { ...approved, senderId: 'sender-2', decision: 'denied' };
  const account = makeAccount('acc-proactive', { revision: 7, pairings: [approved, denied] });
  const mutations = [];
  const settings = {
    async query() {
      return { channels: [account], installations: [{ id: ['bot'], name: 'Bot' }] };
    },
    async mutation(method, input) {
      mutations.push({ method, input });
      return okReply({ kind: 'applied', revision: 8, generation: 1 });
    },
  };
  const store = stateMod.createWechatSettingsStore(settings, undefined);
  try {
    await store.load(false);
    await store.setPairingProactive(account, denied, true);
    assert.deepEqual(mutations, []);

    await store.setPairingProactive(account, approved, true);
    assert.deepEqual(mutations, [
      {
        method: 'channelPair',
        input: {
          id: 'acc-proactive',
          expectedRevision: 7,
          conversationId: 'conv-1',
          senderId: 'sender-1',
          decision: 'approved',
          proactiveEnabled: true,
        },
      },
    ]);
    assert.equal(store.errorKey(), null);
    assert.equal(store.busy(), false);
  } finally {
    store.dispose();
  }
});

test('accountStatusDisplay maps connected ilink_context_expired detail to a warning status', () => {
  assert.deepEqual(
    stateMod.accountStatusDisplay(
      makeAccount('acc-ok', { enabled: true, status: 'connected', statusDetail: null }),
    ),
    { key: 'status.connected', tone: 'success' },
  );
  assert.deepEqual(
    stateMod.accountStatusDisplay(
      makeAccount('acc-ctx', {
        enabled: true,
        status: 'connected',
        statusDetail: 'ilink_context_expired',
      }),
    ),
    { key: 'status.context_expired', tone: 'warning' },
  );
  assert.deepEqual(
    stateMod.accountStatusDisplay(
      makeAccount('acc-disabled', {
        enabled: false,
        status: 'connected',
        statusDetail: 'ilink_context_expired',
      }),
    ),
    { key: 'status.disabled', tone: 'muted' },
  );
  assert.deepEqual(
    stateMod.accountStatusDisplay(
      makeAccount('acc-expired', {
        enabled: true,
        status: 'session_expired',
        statusDetail: 'ilink_session_expired',
      }),
    ),
    { key: 'status.session_expired', tone: 'danger' },
  );
});
