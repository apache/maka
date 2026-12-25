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

const stubPlugin = {
  name: 'stub-nsh-and-workbench',
  setup(build) {
    build.onResolve({ filter: /^nsh$/ }, () => ({ path: 'nsh', namespace: 'stub' }));
    build.onLoad({ filter: /.*/, namespace: 'stub' }, () => ({
      contents: `
        export function signal(initial) {
          let value = initial;
          const fn = () => value;
          fn.set = (next) => { value = next; };
          return fn;
        }
      `,
      loader: 'js',
    }));
    build.onResolve({ filter: /settingsOperations$/ }, () => ({
      path: 'settingsOperations',
      namespace: 'stub-ops',
    }));
    build.onLoad({ filter: /.*/, namespace: 'stub-ops' }, () => ({
      contents: `
        export function settingsValue(reply) {
          return reply.receipt.outcome.result.value;
        }
      `,
      loader: 'js',
    }));
  },
};

const stateMod = await loadPluginModule('ui/state.ts', { plugins: [stubPlugin] });
const discardMod = await loadPluginModule(
  '../../../products/maka/workbench/app/settingsDiscard.ts',
  { plugins: [stubPlugin] },
);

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

const DISCORD_ACC = {
  id: '11111111-1111-4111-8111-111111111111',
  revision: 2,
  generation: 3,
  installationId: ['inst-1'],
  providerPackage: 'maka.channel.discord',
  channelKind: 'discord',
  enabled: true,
  config: { label: 'Primary Bot', chatScope: 'dm' },
  credentialConfigured: true,
  status: 'connected',
  statusDetail: null,
  updatedAt: 1000,
  pairings: [
    {
      conversationId: 'dm-1',
      senderId: 'user-1',
      decision: 'pending',
      generation: 3,
      replyDelivered: false,
      proactiveEnabled: false,
      updatedAt: 1001,
    },
    {
      conversationId: 'dm-2',
      senderId: 'user-2',
      decision: 'approved',
      generation: 3,
      replyDelivered: true,
      proactiveEnabled: false,
      updatedAt: 1002,
    },
  ],
};

const FOREIGN_ACC = {
  ...DISCORD_ACC,
  id: '22222222-2222-4222-8222-222222222222',
  providerPackage: 'thirdparty.channel.discord-clone',
  channelKind: 'discord',
};

test('store queries channelKind=discord and secondary-filters providerPackage=maka.channel.discord', async () => {
  const queries = [];
  const settings = {
    query: async (method, input) => {
      queries.push({ method, input });
      return {
        channels: [DISCORD_ACC, FOREIGN_ACC],
        installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
      };
    },
    mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const discord = {
    query: async () => ({
      profiles: [{ accountId: DISCORD_ACC.id, botId: '999', username: 'MakaBot' }],
    }),
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);
    assert.equal(queries.at(-1).method, 'channelQuery');
    assert.deepEqual(queries.at(-1).input, { channelKind: 'discord' });
    assert.equal(store.accounts().length, 1);
    assert.equal(store.accounts()[0].id, DISCORD_ACC.id);
    assert.equal(store.profiles()[DISCORD_ACC.id].username, 'MakaBot');
    assert.equal(store.pendingPairings().length, 1);
    assert.equal(store.reviewedPairings().length, 1);
  } finally {
    store.dispose();
  }
});

test('saveForm atomically saves config + secret attachment via host.settingsMutation without leaking token in config', async () => {
  const hostCalls = [];
  const discordMutations = [];
  const settings = {
    query: async () => ({
      channels: [],
      installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
    }),
    mutation: async () => okReply({ kind: 'applied', revision: 1, generation: 1 }),
  };
  const discord = {
    query: async () => ({ profiles: [] }),
    mutation: async (method, input) => {
      discordMutations.push({ method, input });
      return okReply({ activeAccounts: 1 });
    },
  };
  const host = {
    settingsMutation: async (endpoint, method, input, secret) => {
      hostCalls.push({ endpoint, method, input, secret });
      return okReply({ kind: 'applied', revision: 1, generation: 1 });
    },
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);

    store.labelDraft.set('Work Bot');
    store.botTokenDraft.set('Bot MTAx.GhIjKl.secret_value_123456');
    store.apiBaseUrlDraft.set('http://insecure.example.com/api/v10');
    assert.equal(await store.saveForm(), false);
    assert.equal(store.errorKey(), 'error.invalidApiBaseUrl');
    assert.equal(hostCalls.length, 0);

    store.apiBaseUrlDraft.set('https://discord.example.com/api/v10/');
    store.chatScopeDraft.set('dm_and_mentions');
    assert.equal(await store.saveForm(), true);
    assert.equal(hostCalls.length, 1);
    const call = hostCalls[0];
    assert.equal(call.endpoint, 'settings');
    assert.equal(call.method, 'channelSave');
    assert.equal(call.input.providerPackage, 'maka.channel.discord');
    assert.equal(call.input.channelKind, 'discord');
    assert.equal(call.input.credential, 'replace');
    assert.deepEqual(call.input.config, {
      label: 'Work Bot',
      chatScope: 'dm_and_mentions',
      apiBaseUrl: 'https://discord.example.com/api/v10',
    });
    assert.equal(JSON.stringify(call.input).includes('secret_value'), false);
    assert.equal(call.secret, 'MTAx.GhIjKl.secret_value_123456');
    assert.deepEqual(discordMutations, [{ method: 'reconcileNow', input: {} }]);
    assert.equal(store.isDirty(), false);
  } finally {
    store.dispose();
  }
});

test('unsaved form leave guard blocks navigation when dirty, resets on discard, and passes when clean', async () => {
  const settings = {
    query: async () => ({
      channels: [DISCORD_ACC],
      installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
    }),
    mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const discord = {
    query: async () => ({ profiles: [] }),
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);
    const discard = discardMod.createSettingsDiscard(
      () => store.isDirty(),
      () => store.discardDraft(),
    );

    let attachedNav = null;
    const fakeInput = {
      settings: {
        attach(nav) {
          attachedNav = nav;
          return () => {
            attachedNav = null;
          };
        },
      },
    };
    fakeInput.settings.attach({ leave: discard.leave, busy: () => store.busy() });

    let leftCount = 0;
    assert.equal(store.isDirty(), false);
    assert.equal(attachedNav.busy(), false);
    attachedNav.leave(() => {
      leftCount += 1;
    });
    assert.equal(leftCount, 1);

    store.botTokenDraft.set('unsaved-token');
    assert.equal(store.isDirty(), true);
    attachedNav.leave(() => {
      leftCount += 1;
    });
    assert.equal(leftCount, 1);
    assert.equal(discard.asking(), true);

    discard.discard();
    assert.equal(leftCount, 2);
    assert.equal(store.isDirty(), false);
    assert.equal(store.botTokenDraft(), '');
  } finally {
    store.dispose();
  }
});

test('disabled account skips inline testConnection and pairing proactive toggle sends approved mutation', async () => {
  const mutations = [];
  const discordQueries = [];
  const settings = {
    query: async () => ({
      channels: [DISCORD_ACC],
      installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
    }),
    mutation: async (method, input) => {
      mutations.push({ method, input });
      return okReply({ kind: 'applied', revision: 3, generation: 3 });
    },
  };
  const discord = {
    query: async (method, input) => {
      discordQueries.push({ method, input });
      return { profiles: [] };
    },
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);
    const queriesBefore = discordQueries.length;
    await store.testConnection({ ...DISCORD_ACC, enabled: false });
    assert.equal(discordQueries.length, queriesBefore);

    await store.setPairingProactive(DISCORD_ACC, DISCORD_ACC.pairings[1], true);
    assert.equal(mutations.length, 1);
    assert.deepEqual(mutations[0], {
      method: 'channelPair',
      input: {
        id: DISCORD_ACC.id,
        expectedRevision: DISCORD_ACC.revision,
        conversationId: 'dm-2',
        senderId: 'user-2',
        decision: 'approved',
        proactiveEnabled: true,
      },
    });
  } finally {
    store.dispose();
  }
});

test('store defers load and polling to mount() and stops polling on unmount()', async () => {
  let queryCount = 0;
  const origSetInterval = globalThis.setInterval;
  const origClearInterval = globalThis.clearInterval;
  const activeTimers = new Set();
  let nextHandle = 1;
  globalThis.setInterval = (fn) => {
    const id = nextHandle++;
    activeTimers.add({ id, fn });
    return id;
  };
  globalThis.clearInterval = (id) => {
    for (const item of activeTimers) {
      if (item.id === id) activeTimers.delete(item);
    }
  };

  try {
    const settings = {
      query: async () => {
        queryCount += 1;
        return {
          channels: [DISCORD_ACC],
          installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
        };
      },
      mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
    };
    const discord = {
      query: async () => ({ profiles: [] }),
      mutation: async () => okReply({ activeAccounts: 1 }),
    };
    const host = {
      settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
    };

    const store = stateMod.createDiscordSettingsStore(settings, discord, host);
    // Constructor must NOT fire queries or start background interval
    assert.equal(queryCount, 0);
    assert.equal(activeTimers.size, 0);

    store.mount();
    assert.equal(activeTimers.size, 1);
    await Promise.resolve();
    assert.equal(queryCount, 1);

    // Tick the mounted interval
    const [timer] = [...activeTimers];
    timer.fn();
    await Promise.resolve();
    assert.equal(queryCount, 2);

    // Unmount clears the interval so background IPC stops when settings close
    store.unmount();
    assert.equal(activeTimers.size, 0);
    store.dispose();
  } finally {
    globalThis.setInterval = origSetInterval;
    globalThis.clearInterval = origClearInterval;
  }
});

test('draft botToken testConnection does not pollute existing account profiles after cancelling edit', async () => {
  const settings = {
    query: async () => ({
      channels: [DISCORD_ACC],
      installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
    }),
    mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const discord = {
    query: async (method) => {
      if (method === 'accountProfiles') {
        return { profiles: [{ accountId: DISCORD_ACC.id, botId: '999', username: 'LiveBot' }] };
      }
      return {
        ok: true,
        botId: '777',
        username: 'DraftBot',
        globalName: null,
        discriminator: null,
      };
    },
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);
    assert.deepEqual(store.profiles()[DISCORD_ACC.id], { botId: '999', username: 'LiveBot' });

    store.startEdit(DISCORD_ACC);
    store.botTokenDraft.set('draft-test-token-value');
    await store.testConnection();
    assert.deepEqual(store.testFeedback(), {
      kind: 'ok',
      botId: '777',
      username: 'DraftBot',
      accountId: DISCORD_ACC.id,
    });
    // Online account profile must remain untouched
    assert.deepEqual(store.profiles()[DISCORD_ACC.id], { botId: '999', username: 'LiveBot' });

    store.discardDraft();
    assert.deepEqual(store.profiles()[DISCORD_ACC.id], { botId: '999', username: 'LiveBot' });
  } finally {
    store.dispose();
  }
});

test('generateUuid falls back cleanly when crypto.randomUUID is unavailable (e.g. LAN HTTP web-nsh)', () => {
  const origCrypto = globalThis.crypto;
  Object.defineProperty(globalThis, 'crypto', {
    value: {
      getRandomValues: (arr) => {
        for (let i = 0; i < arr.length; i += 1) arr[i] = (i * 17 + 3) & 0xff;
        return arr;
      },
    },
    configurable: true,
  });
  try {
    const id = stateMod.generateUuid();
    assert.match(id, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  } finally {
    Object.defineProperty(globalThis, 'crypto', { value: origCrypto, configurable: true });
  }
});

test('canTestForm guards blank token, disabled/unconfigured accounts, and endpoint changes', async () => {
  const accounts = [DISCORD_ACC];
  const discordQueries = [];
  const settings = {
    query: async () => ({
      channels: accounts,
      installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
    }),
    mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const discord = {
    query: async (method, input) => {
      discordQueries.push({ method, input });
      if (method === 'accountProfiles') return { profiles: [] };
      return { ok: true, botId: '999', username: 'MakaBot', globalName: null, discriminator: null };
    },
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    await store.load(false);
    assert.equal(store.canTestForm(), false);

    const draftToken = ['synthetic', 'discord', 'token'].join('-');
    store.botTokenDraft.set(draftToken);
    assert.equal(store.canTestForm(), true);

    store.startEdit(accounts[0]);
    assert.equal(store.canTestForm(), true);

    store.apiBaseUrlDraft.set('https://discord-proxy.example.com/api/v10');
    assert.equal(store.canTestForm(), false);
    const testsBefore = discordQueries.filter((q) => q.method === 'testConnection').length;
    await store.testConnection();
    assert.equal(store.errorKey(), 'error.tokenRequired');
    assert.equal(discordQueries.filter((q) => q.method === 'testConnection').length, testsBefore);

    store.botTokenDraft.set(draftToken);
    assert.equal(store.canTestForm(), true);

    store.apiBaseUrlDraft.set('http://insecure.example.com/api/v10');
    assert.equal(store.canTestForm(), false);

    accounts[0] = {
      ...DISCORD_ACC,
      config: { ...DISCORD_ACC.config, apiBaseUrl: 'https://custom-discord.example.com/api/v10' },
    };
    await store.load(true);
    store.startEdit(accounts[0]);
    assert.equal(store.canTestForm(), true);
    store.apiBaseUrlDraft.set('');
    assert.equal(store.canTestForm(), false);

    accounts[0] = { ...DISCORD_ACC, enabled: false };
    await store.load(true);
    store.startEdit(accounts[0]);
    assert.equal(store.canTestForm(), false);
    await store.testConnection();
    assert.equal(store.errorKey(), null);
    assert.equal(discordQueries.filter((q) => q.method === 'testConnection').length, testsBefore);

    accounts[0] = { ...DISCORD_ACC, enabled: true, credentialConfigured: false };
    await store.load(true);
    store.startEdit(accounts[0]);
    assert.equal(store.canTestForm(), false);
  } finally {
    store.dispose();
  }
});

test('second mount refreshes silently without loading flicker and silent recovery clears loadFailed', async () => {
  let failQuery = false;
  let queryCount = 0;
  let resolveSecond = null;
  const settings = {
    query: async () => {
      queryCount += 1;
      if (failQuery) throw new Error('offline');
      if (queryCount === 3) {
        await new Promise((resolve) => {
          resolveSecond = resolve;
        });
      }
      return {
        channels: [DISCORD_ACC],
        installations: [{ id: ['inst-1'], name: 'Main Assistant' }],
      };
    },
    mutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };
  const discord = {
    query: async () => ({ profiles: [] }),
    mutation: async () => okReply({ activeAccounts: 1 }),
  };
  const host = {
    settingsMutation: async () => okReply({ kind: 'applied', revision: 3, generation: 3 }),
  };

  const store = stateMod.createDiscordSettingsStore(settings, discord, host);
  try {
    // First failed non-silent load sets error.loadFailed; subsequent silent recovery clears it.
    failQuery = true;
    await store.load(false);
    assert.equal(store.errorKey(), 'error.loadFailed');

    failQuery = false;
    await store.load(true);
    assert.equal(store.errorKey(), null);
    assert.equal(store.loading(), false);

    // Remount after first successful load keeps loading() false while refreshing in background.
    store.mount();
    assert.equal(store.loading(), false);
    assert.equal(queryCount, 3);
    resolveSecond?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    assert.equal(store.loading(), false);
    assert.equal(store.accounts().length, 1);
  } finally {
    store.dispose();
  }
});
