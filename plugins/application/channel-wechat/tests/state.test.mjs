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
    config: { baseUrl: 'https://ilinkai.weixin.qq.com' },
    credentialConfigured: false,
    status: 'awaiting_login',
    statusDetail: null,
    updatedAt: 1,
    pairings: [],
    ...overrides,
  };
}

test('P1-3: cancelling while startQrLogin is in-flight cancels the late loginId and never resurrects QR flow', async () => {
  const accounts = [];
  const calls = { settings: [], wechat: [] };
  let resolveStart;

  const settings = {
    async query(method) {
      if (method === 'channelQuery') {
        return { channels: [...accounts], installations: [{ id: ['bot'], name: 'Bot' }] };
      }
      throw new Error(`unexpected query: ${method}`);
    },
    async mutation(method, input) {
      calls.settings.push({ method, input });
      if (method === 'channelSave') {
        accounts.push(makeAccount(input.id, { revision: 1, generation: 1 }));
        return okReply({ kind: 'applied', revision: 1, generation: 1 });
      }
      if (method === 'channelRemove') {
        const idx = accounts.findIndex((a) => a.id === input.id);
        if (idx !== -1) accounts.splice(idx, 1);
        return okReply({ kind: 'applied', revision: 2, generation: 1 });
      }
      throw new Error(`unexpected settings mutation: ${method}`);
    },
  };

  const wechat = {
    async query() {
      throw new Error('unexpected wechat query');
    },
    async mutation(method, input) {
      calls.wechat.push({ method, input });
      if (method === 'startQrLogin') {
        return await new Promise((resolve) => {
          resolveStart = resolve;
        });
      }
      if (method === 'cancelQrLogin') {
        return okReply({ cancelled: true });
      }
      if (method === 'pollQrLogin') {
        throw new Error('pollQrLogin must never run after cancelled startQrLogin');
      }
      return okReply({});
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    await store.load(false);
    const startPromise = store.startNewAccountLogin();
    while (!resolveStart) {
      await new Promise((r) => setTimeout(r, 5));
    }

    // User cancels while startQrLogin is still awaiting network response.
    await store.cancelQrLogin();
    assert.equal(store.qrFlow().status, 'idle');

    // Late startQrLogin resolves: store must immediately cancel the returned loginId on host.
    resolveStart(
      okReply({
        loginId: 'late-login-id',
        qrContent: 'https://login.weixin.qq.com/l/late',
        expiresAt: Date.now() + 60_000,
      }),
    );
    await startPromise;
    await new Promise((r) => setTimeout(r, 15));

    assert.equal(store.qrFlow().status, 'idle');
    assert.ok(
      calls.wechat.some((c) => c.method === 'cancelQrLogin' && c.input.loginId === 'late-login-id'),
      'late loginId must be cancelled on host',
    );
    assert.ok(
      !calls.wechat.some((c) => c.method === 'pollQrLogin'),
      'pollQrLogin must not start for cancelled session',
    );
    assert.equal(accounts.length, 0, 'cancelled new draft account must be removed');
  } finally {
    store.dispose();
  }
});

test('P1-3: startNewAccountLogin removes newly created empty draft when startQrLogin fails', async () => {
  const accounts = [];
  const removedIds = [];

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

  const wechat = {
    async query() {
      return {};
    },
    async mutation(method) {
      if (method === 'startQrLogin') {
        throw new Error('ilink_qr_start_failed');
      }
      return okReply({});
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    await store.load(false);
    await store.startNewAccountLogin();
    assert.equal(store.qrFlow().status, 'idle');
    assert.equal(store.errorKey(), 'error.qrStartFailed');
    assert.equal(removedIds.length, 1, 'empty draft must be cleaned up via channelRemove');
    assert.equal(accounts.length, 0, 'no zombie awaiting_login draft should remain');
  } finally {
    store.dispose();
  }
});

test('P1-3 & P2-2: reloginAccount cancels active QR defensively, qrSecondsLeft ticks without mutating qrFlow, and unmount clears all timers/polling', async () => {
  const existingAcc = makeAccount('11111111-1111-4111-8111-111111111111', {
    revision: 2,
    generation: 2,
    credentialConfigured: true,
    status: 'connected',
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
      return {};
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
      if (method === 'cancelQrLogin') {
        return okReply({ cancelled: true });
      }
      return okReply({});
    },
  };

  const store = stateMod.createWechatSettingsStore(settings, wechat);
  try {
    store.mount();
    await store.load(false);

    // Open initial QR flow via new account login.
    await store.startNewAccountLogin();
    assert.equal(store.qrFlow().status, 'waiting');
    assert.equal(store.qrFlow().loginId, 'login-1');
    const qrRefBeforeTick = store.qrFlow();

    // P2-2 #1: wait > 1.1s for 1Hz countdown tick + waiting poll; qrFlow reference MUST NOT change!
    await new Promise((r) => setTimeout(r, 1150));
    assert.equal(
      store.qrFlow(),
      qrRefBeforeTick,
      'countdown ticks and steady waiting polls must not replace qrFlow state object',
    );
    assert.ok(store.qrSecondsLeft() > 0);

    // P1-3 #3: reloginAccount defensively cancels login-1 before starting login-2.
    await store.reloginAccount(existingAcc);
    assert.ok(
      wechatCalls.some((c) => c.method === 'cancelQrLogin' && c.input.loginId === 'login-1'),
      'reloginAccount must cancel active QR login defensively',
    );
    assert.equal(store.qrFlow().loginId, 'login-2');

    // Trigger copyQrLink so copyTimer is active, then unmount() must clear ALL timers & stop polling.
    await store.copyQrLink('https://login.weixin.qq.com/l/test');
    assert.equal(store.copiedLink(), true);

    store.unmount();
    assert.equal(store.copiedLink(), false);
    const pollsAtUnmount = pollCount;
    await new Promise((r) => setTimeout(r, 1100));
    assert.equal(
      pollCount,
      pollsAtUnmount,
      'foreground QR poll loop must remain stopped after unmount()',
    );
  } finally {
    store.dispose();
  }
});
