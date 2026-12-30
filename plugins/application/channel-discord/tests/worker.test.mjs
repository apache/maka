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

const workerMod = await loadPluginModule('worker.ts');
const { DiscordRuntimeCoordinator } = workerMod;

const TEST_TOKEN = ['MTAxMjM0NTY3ODkwMTIzNDU2Nw', 'GhIjKl', 'secret_bot_token_value_123456'].join(
  '.',
);
const ACCOUNT_ID = '11111111-2222-4333-8444-555555555555';

async function waitFor(predicate, timeoutMs = 2000) {
  const start = Date.now();
  while (!predicate()) {
    if (Date.now() - start > timeoutMs) {
      throw new Error('Timed out waiting for condition');
    }
    await new Promise((r) => setTimeout(r, 5));
  }
}

class FakeWebSocketServer {
  constructor(options = {}) {
    this.nextId = 1;
    this.connections = [];
    this.sockets = new Map();
    this.onConnect = options.onConnect ?? null;
    this.onSend = options.onSend ?? null;
  }

  createClient() {
    return {
      connect: async (request) => {
        if (this.onConnect) {
          await this.onConnect(request, this.connections.length);
        }
        const socketId = this.nextId++;
        const sock = {
          socketId,
          url: request.url,
          sent: [],
          closed: false,
          closeCode: null,
          closeReason: null,
          queue: [],
          waiters: [],
        };
        this.sockets.set(socketId, sock);
        this.connections.push(sock);
        return { socketId, protocol: null };
      },
      send: async (socketId, data) => {
        const sock = this.sockets.get(socketId);
        if (!sock || sock.closed) throw new Error('socket closed');
        const parsed = JSON.parse(data);
        if (this.onSend) {
          await this.onSend(sock, parsed);
        }
        sock.sent.push(parsed);
      },
      recv: async (socketId) => {
        const sock = this.sockets.get(socketId);
        if (!sock) return { kind: 'closed', code: null, reason: 'missing' };
        if (sock.queue.length > 0) return sock.queue.shift();
        if (sock.closed) return { kind: 'closed', code: sock.closeCode, reason: sock.closeReason };
        return await new Promise((resolve) => {
          sock.waiters.push(resolve);
        });
      },
      close: async (socketId, code, reason) => {
        const sock = this.sockets.get(socketId);
        if (!sock || sock.closed) return;
        sock.closed = true;
        sock.closeCode = code ?? null;
        sock.closeReason = reason ?? null;
        while (sock.waiters.length > 0) {
          const resolve = sock.waiters.shift();
          resolve({ kind: 'closed', code: null, reason: 'closing' });
        }
      },
    };
  }

  pushJson(socketId, payload) {
    const sock = this.sockets.get(socketId);
    const frame = { kind: 'text', data: JSON.stringify(payload) };
    if (sock.waiters.length > 0) {
      sock.waiters.shift()(frame);
    } else {
      sock.queue.push(frame);
    }
  }

  pushClose(socketId, code, reason = '') {
    const sock = this.sockets.get(socketId);
    sock.closed = true;
    sock.closeCode = code;
    sock.closeReason = reason;
    const frame = { kind: 'closed', code, reason };
    if (sock.waiters.length > 0) {
      sock.waiters.shift()(frame);
    } else {
      sock.queue.push(frame);
    }
  }
}

function makeAccount(overrides = {}) {
  return {
    id: ACCOUNT_ID,
    revision: 1,
    generation: 1,
    installationId: ['inst-1'],
    providerPackage: 'maka.channel.discord',
    channelKind: 'discord',
    config: { label: 'My Bot', chatScope: 'dm' },
    status: 'stopped',
    statusDetail: null,
    updatedAt: 1000,
    ...overrides,
  };
}

function createHarness(options = {}) {
  const accounts = options.accounts ?? [makeAccount()];
  const secrets = new Map(options.secrets ?? [[ACCOUNT_ID, TEST_TOKEN]]);
  const statuses = [];
  const inbounds = [];
  const outboxAcks = [];
  const feedbackAcks = [];
  const outboxQueue = options.outboxQueue ?? [];
  const feedbackQueue = options.feedbackQueue ?? [];
  const httpCalls = [];
  let outboxPulls = 0;

  const runtime = {
    listWorkerAccounts: async () => accounts,
    readCredential: async (id, generation) => ({
      kind: 'found',
      secret: secrets.get(id) ?? null,
      generation,
    }),
    reportStatus: async (id, generation, status, detail) => {
      statuses.push({ id, generation, status, detail: detail ?? null });
      return { kind: 'applied' };
    },
    submitInbound: async (input) => {
      inbounds.push(input);
      return options.onInbound
        ? options.onInbound(input)
        : { outcome: 'accepted', sequence: inbounds.length, feedbackStage: 'accepted' };
    },
    pullOutbox: async () => {
      outboxPulls += 1;
      const items = outboxQueue.splice(0, 20);
      const feedback = feedbackQueue.splice(0, 20);
      return { kind: 'ready', items, feedback };
    },
    ackOutbox: async (input) => {
      outboxAcks.push(input);
      return {
        kind: 'updated',
        status: input.outcome === 'delivered' ? 'delivered' : 'pending',
        attempts: 1,
      };
    },
    ackFeedback: async (id, generation, throughSequence) => {
      feedbackAcks.push({ id, generation, throughSequence });
      return { kind: 'applied' };
    },
  };

  const http = {
    fetch: async (req) => {
      httpCalls.push(req);
      if (options.onHttp) return await options.onHttp(req, httpCalls.length);
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/users/@me')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            id: 'bot-999',
            username: 'MakaDiscordBot',
            global_name: 'Maka',
            discriminator: '0',
          }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const wsServer = new FakeWebSocketServer(options.wsOptions);
  const coordinator = new DiscordRuntimeCoordinator(runtime, http, wsServer.createClient(), {
    reconcileIntervalMs: 60_000,
    outboxIdlePollMs: 15,
    outboxBusyPollMs: 5,
    backoffBaseMs: 15,
    backoffMaxMs: 40,
    reconnectDelayMs: 10,
    invalidSessionDelayMs: 15,
    minRetryAfterMs: 10,
    ...(options.coordinatorOptions ?? {}),
  });

  return {
    coordinator,
    wsServer,
    statuses,
    inbounds,
    outboxAcks,
    feedbackAcks,
    httpCalls,
    outboxQueue,
    feedbackQueue,
    secrets,
    get outboxPulls() {
      return outboxPulls;
    },
  };
}

test('Gateway HELLO -> IDENTIFY (dm only 1<<12) -> READY, op:1 heartbeat, and ACK timeout reconnect', async () => {
  const h = createHarness();
  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock1 = h.wsServer.connections[0];
    assert.equal(sock1.url, 'wss://gateway.discord.gg/?v=10&encoding=json');
    const gwReq = h.httpCalls.find((c) => c.url.endsWith('/gateway/bot'));
    assert.equal(gwReq.headers.Authorization, `Bot ${TEST_TOKEN}`);

    h.wsServer.pushJson(sock1.socketId, {
      op: 10,
      d: { heartbeat_interval: 40 },
      s: null,
      t: null,
    });
    await waitFor(() => sock1.sent.some((p) => p.op === 2));
    const identify = sock1.sent.find((p) => p.op === 2);
    assert.equal(identify.d.token, TEST_TOKEN);
    // P1 #4: default dm mode must NOT request privileged MESSAGE_CONTENT intent (1 << 15)
    assert.equal(identify.d.intents, 1 << 12);

    h.wsServer.pushJson(sock1.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: {
        user: { id: 'bot-999', username: 'MakaBot' },
        session_id: 'sess-1',
        resume_gateway_url: 'wss://resume.discord.gg',
      },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));
    assert.deepEqual(h.coordinator.accountProfiles(), {
      profiles: [{ accountId: ACCOUNT_ID, botId: 'bot-999', username: 'MakaBot' }],
    });

    const beforeCount = sock1.sent.filter((p) => p.op === 1).length;
    h.wsServer.pushJson(sock1.socketId, { op: 1, d: null, s: null, t: null });
    await waitFor(() => sock1.sent.filter((p) => p.op === 1).length > beforeCount);
    assert.equal(sock1.sent.filter((p) => p.op === 1).at(-1).d, 1);

    await waitFor(() => h.wsServer.connections.length >= 2, 1500);
    assert.equal(sock1.closed, true);
    assert.equal(sock1.closeCode, 4000);
    assert.equal(h.wsServer.connections[1].url, 'wss://resume.discord.gg/?v=10&encoding=json');
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Gateway op:7 RECONNECT -> RESUME, op:9 before RESUMED falls back to /gateway/bot + IDENTIFY, and untrusted resume_gateway_url is discarded', async () => {
  const h = createHarness();
  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock1 = h.wsServer.connections[0];
    h.wsServer.pushJson(sock1.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock1.sent.some((p) => p.op === 2));
    h.wsServer.pushJson(sock1.socketId, {
      op: 0,
      s: 42,
      t: 'READY',
      d: {
        user: { id: 'bot-999', username: 'MakaBot' },
        session_id: 'sess-abc',
        resume_gateway_url: 'wss://resume-gw.discord.gg',
      },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    // op:7 RECONNECT -> connects to resume_gateway_url and sends op:6 RESUME
    h.wsServer.pushJson(sock1.socketId, { op: 7, d: null, s: null, t: null });
    await waitFor(() => h.wsServer.connections.length === 2);
    const sock2 = h.wsServer.connections[1];
    assert.equal(sock2.url, 'wss://resume-gw.discord.gg/?v=10&encoding=json');
    h.wsServer.pushJson(sock2.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock2.sent.some((p) => p.op === 6));
    assert.deepEqual(sock2.sent.find((p) => p.op === 6).d, {
      token: TEST_TOKEN,
      session_id: 'sess-abc',
      seq: 42,
    });

    // P1 #7: op:9 (d=true) BEFORE RESUMED must clear stale session and fall back to /gateway/bot + IDENTIFY
    h.wsServer.pushJson(sock2.socketId, { op: 9, d: true, s: null, t: null });
    await waitFor(() => h.wsServer.connections.length === 3);
    const sock3 = h.wsServer.connections[2];
    assert.equal(sock3.url, 'wss://gateway.discord.gg/?v=10&encoding=json');
    h.wsServer.pushJson(sock3.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock3.sent.some((p) => p.op === 2));

    // P0 #2: READY returning an attacker resume_gateway_url must be discarded on reconnect
    h.wsServer.pushJson(sock3.socketId, {
      op: 0,
      s: 99,
      t: 'READY',
      d: {
        user: { id: 'bot-999', username: 'MakaBot' },
        session_id: 'sess-untrusted',
        resume_gateway_url: 'wss://attacker.example.com/steal',
      },
    });
    await waitFor(() => h.statuses.filter((s) => s.status === 'connected').length === 2);
    h.wsServer.pushJson(sock3.socketId, { op: 7, d: null, s: null, t: null });
    await waitFor(() => h.wsServer.connections.length === 4);
    assert.equal(h.wsServer.connections[3].url, 'wss://gateway.discord.gg/?v=10&encoding=json');
  } finally {
    await h.coordinator.cleanup();
  }
});

test('HELLO timeout and heartbeat send failure tear down zombie sockets and reconnect', async () => {
  let failFirstHeartbeat = true;
  const h = createHarness({
    coordinatorOptions: { helloTimeoutMs: 40 },
    wsOptions: {
      onSend: async (_sock, payload) => {
        if (payload.op === 1 && failFirstHeartbeat) {
          failFirstHeartbeat = false;
          throw new Error('broken pipe');
        }
      },
    },
  });
  h.coordinator.start();
  try {
    // Socket 1 never receives HELLO -> must time out and open Socket 2
    await waitFor(() => h.wsServer.connections.length >= 2, 1000);
    assert.equal(h.wsServer.connections[0].closeReason, 'hello_timeout');

    // Socket 2 gets HELLO with 25ms interval; heartbeat send throws -> must close and open Socket 3
    const sock2 = h.wsServer.connections[1];
    h.wsServer.pushJson(sock2.socketId, {
      op: 10,
      d: { heartbeat_interval: 25 },
      s: null,
      t: null,
    });
    await waitFor(() => h.wsServer.connections.length >= 3, 1000);
    assert.equal(sock2.closeReason, 'heartbeat_send_failed');
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Dead resume_gateway_url connect failure falls back to /gateway/bot and fresh IDENTIFY', async () => {
  const h = createHarness({
    wsOptions: {
      onConnect: async (req) => {
        if (req.url.startsWith('wss://dead-resume.discord.gg')) {
          throw new Error('ECONNREFUSED');
        }
      },
    },
  });
  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock1 = h.wsServer.connections[0];
    h.wsServer.pushJson(sock1.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock1.sent.some((p) => p.op === 2));
    h.wsServer.pushJson(sock1.socketId, {
      op: 0,
      s: 7,
      t: 'READY',
      d: {
        user: { id: 'bot-999', username: 'MakaBot' },
        session_id: 'sess-dead',
        resume_gateway_url: 'wss://dead-resume.discord.gg',
      },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));
    h.wsServer.pushJson(sock1.socketId, { op: 7, d: null, s: null, t: null });

    // After dead-resume fails to connect, next attempt must fall back to /gateway/bot + op:2 IDENTIFY
    await waitFor(() => h.wsServer.connections.length === 2, 1500);
    const sock2 = h.wsServer.connections[1];
    assert.equal(sock2.url, 'wss://gateway.discord.gg/?v=10&encoding=json');
    h.wsServer.pushJson(sock2.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock2.sent.some((p) => p.op === 2));
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Fatal close codes 4004 and 4014 immediately stop reconnect loop and report clear error', async () => {
  for (const [code, expectedPattern] of [
    [4004, /4004.*Authentication failed/i],
    [4014, /4014.*Disallowed intent/i],
  ]) {
    const h = createHarness();
    h.coordinator.start();
    try {
      await waitFor(() => h.wsServer.connections.length === 1);
      const sock = h.wsServer.connections[0];
      h.wsServer.pushClose(sock.socketId, code, 'fatal');
      await waitFor(() => h.statuses.some((s) => s.status === 'error'));
      const err = h.statuses.find((s) => s.status === 'error');
      assert.match(err.detail, expectedPattern);
      assert.ok(!err.detail.includes(TEST_TOKEN));
      await new Promise((r) => setTimeout(r, 80));
      assert.equal(h.wsServer.connections.length, 1);
    } finally {
      await h.coordinator.cleanup();
    }
  }
});

test('awaiting_token worker restarts on reconcileOnce once secret is stored', async () => {
  const h = createHarness({ secrets: [] });
  h.coordinator.start();
  try {
    await waitFor(() => h.statuses.some((s) => s.status === 'awaiting_token'));
    assert.equal(h.wsServer.connections.length, 0);
    h.secrets.set(ACCOUNT_ID, TEST_TOKEN);
    await h.coordinator.reconcileNow();
    await waitFor(() => h.wsServer.connections.length === 1);
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Inbound MESSAGE_CREATE strips mention, ignores bot/self, and sends pairing guide on pairing_required', async () => {
  const h = createHarness({
    accounts: [makeAccount({ config: { label: 'Guild Bot', chatScope: 'dm_and_mentions' } })],
    onInbound: (input) =>
      input.senderId === 'new-user'
        ? { outcome: 'pairing_required' }
        : { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' },
  });
  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock.sent.some((p) => p.op === 2));
    assert.equal(sock.sent[0].d.intents, (1 << 0) | (1 << 9) | (1 << 12));
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { user: { id: 'bot-999', username: 'MakaBot' }, session_id: 'sess-1' },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-bot', channel_id: 'ch-1', content: 'loop', author: { id: 'bot-2', bot: true } },
    });
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 3,
      t: 'MESSAGE_CREATE',
      d: {
        id: 'm-1',
        channel_id: 'ch-guild-1',
        guild_id: 'g-1',
        content: '<@!bot-999> hello from guild',
        author: { id: 'new-user', bot: false },
        mentions: [{ id: 'bot-999' }],
      },
    });

    await waitFor(() => h.inbounds.length === 1);
    assert.deepEqual(h.inbounds[0], {
      id: ACCOUNT_ID,
      generation: 1,
      conversationId: 'ch-guild-1',
      senderId: 'new-user',
      externalMessageId: 'm-1',
      text: 'hello from guild',
      replyTarget: { channelId: 'ch-guild-1', guildId: 'g-1', messageId: 'm-1' },
    });
    await waitFor(() => h.httpCalls.some((c) => c.url.endsWith('/channels/ch-guild-1/messages')));
    const guideCall = h.httpCalls.find((c) => c.url.endsWith('/channels/ch-guild-1/messages'));
    const guideBody = JSON.parse(guideCall.body);
    assert.match(guideBody.content, /pending approval/i);
    assert.equal(guideBody.message_reference.message_id, 'm-1');
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Outbox handles typing feedback, 2000-char chunking with surrogate pairs, and 429 retry_after', async () => {
  let messagePosts = 0;
  const postedContents = [];
  const emoji = '\u{1F680}';
  const longText = 'a'.repeat(1999) + emoji + 'second-part';

  const h = createHarness({
    feedbackQueue: [
      {
        sequence: 10,
        conversationId: 'ch-dm',
        senderId: 'u-1',
        replyTarget: { channelId: 'ch-dm', guildId: null, messageId: 'm-orig' },
        stage: 'typing',
        updatedAt: 1000,
      },
      {
        sequence: 11,
        conversationId: 'ch-dm',
        senderId: 'u-1',
        replyTarget: { channelId: 'ch-dm', guildId: null, messageId: 'm-orig' },
        stage: 'completed',
        updatedAt: 1001,
      },
    ],
    outboxQueue: [
      {
        id: 77,
        accountId: ACCOUNT_ID,
        generation: 1,
        inboxSequence: 1,
        bakaOutboxSequence: 1,
        chunkIndex: 0,
        conversationId: 'ch-dm',
        senderId: 'u-1',
        replyTarget: { channelId: 'ch-dm', guildId: null, messageId: 'm-orig' },
        text: longText,
        attempts: 0,
        updatedAt: 1000,
      },
    ],
    onHttp: async (req) => {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/typing')) {
        return { status: 204, ok: true, headers: {}, body: '' };
      }
      if (req.url.endsWith('/messages')) {
        messagePosts += 1;
        if (messagePosts === 1) {
          return {
            status: 429,
            ok: false,
            headers: {},
            body: JSON.stringify({ retry_after: 0.02 }),
          };
        }
        postedContents.push(JSON.parse(req.body));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ id: `sent-${messagePosts}` }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  h.coordinator.start();
  try {
    await waitFor(() => h.outboxAcks.length === 1);
    assert.equal(
      h.httpCalls.some((c) => c.url.endsWith('/channels/ch-dm/typing') && c.method === 'POST'),
      true,
    );
    assert.deepEqual(h.feedbackAcks, [{ id: ACCOUNT_ID, generation: 1, throughSequence: 11 }]);
    assert.equal(messagePosts, 3);
    assert.equal(postedContents.length, 2);
    assert.equal(postedContents[0].content.length, 1999);
    assert.equal(postedContents[0].message_reference.message_id, 'm-orig');
    assert.equal(postedContents[1].content, `${emoji}second-part`);
    assert.equal(postedContents[1].message_reference, undefined);
    assert.deepEqual(h.outboxAcks[0], {
      id: ACCOUNT_ID,
      generation: 1,
      outboxId: 77,
      outcome: 'delivered',
    });
  } finally {
    await h.coordinator.cleanup();
  }
});

test('testConnection blocks cross-origin exfiltration of stored Vault token and redacts errors', async () => {
  const h = createHarness();
  try {
    // Valid stored Vault token test uses persisted apiBaseUrl (https://discord.com/api/v10)
    const okRes = await h.coordinator.testConnection({ accountId: ACCOUNT_ID, generation: 1 });
    assert.deepEqual(okRes, {
      ok: true,
      botId: 'bot-999',
      username: 'MakaDiscordBot',
      globalName: 'Maka',
      discriminator: null,
    });

    // P0 #3: Passing an attacker apiBaseUrl without explicit botToken MUST be rejected before any HTTP call
    const callsBefore = h.httpCalls.length;
    const exfilRes = await h.coordinator.testConnection({
      accountId: ACCOUNT_ID,
      generation: 1,
      apiBaseUrl: 'https://attacker.example.com/api/v10',
    });
    assert.equal(exfilRes.ok, false);
    assert.equal(exfilRes.errorCode, 'endpoint_changed_requires_token');
    assert.equal(h.httpCalls.length, callsBefore);

    // Item 3: Draft botToken test with an accountId must NOT overwrite online accountProfiles
    const draftRes = await h.coordinator.testConnection(
      { botToken: 'draft-token-only', accountId: ACCOUNT_ID, generation: 1 },
      {
        fetch: async () => ({
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ id: 'draft-bot-777', username: 'DraftBot', discriminator: '0' }),
        }),
      },
    );
    assert.equal(draftRes.ok, true);
    assert.equal(draftRes.username, 'DraftBot');
    assert.deepEqual(h.coordinator.accountProfiles(), {
      profiles: [{ accountId: ACCOUNT_ID, botId: 'bot-999', username: 'MakaDiscordBot' }],
    });

    // Network error never leaks raw botToken
    const failRes = await h.coordinator.testConnection(
      { botToken: TEST_TOKEN },
      {
        fetch: async () => {
          throw new Error(`network fail Authorization: Bot ${TEST_TOKEN}`);
        },
      },
    );
    assert.equal(failRes.ok, false);
    assert.ok(!failRes.message.includes(TEST_TOKEN));
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Proactive outbox items (inboxSequence=null) omit message_reference', async () => {
  const postedBodies = [];
  const h = createHarness({
    outboxQueue: [
      {
        id: 88,
        accountId: ACCOUNT_ID,
        generation: 1,
        inboxSequence: null,
        bakaOutboxSequence: 2,
        chunkIndex: 0,
        conversationId: 'ch-dm',
        senderId: 'u-1',
        replyTarget: { channelId: 'ch-dm', guildId: null, messageId: 'm-stale-old' },
        text: 'scheduled update',
        attempts: 0,
        updatedAt: 2000,
      },
    ],
    onHttp: async (req) => {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/messages')) {
        postedBodies.push(JSON.parse(req.body));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ id: 'proactive-1' }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  h.coordinator.start();
  try {
    await waitFor(() => h.outboxAcks.length === 1);
    assert.equal(postedBodies.length, 1);
    assert.equal(postedBodies[0].content, 'scheduled update');
    assert.equal(postedBodies[0].message_reference, undefined);
    assert.equal(h.outboxAcks[0].outcome, 'delivered');
  } finally {
    await h.coordinator.cleanup();
  }
});

test('Transient submitInbound error does not close Gateway WS and pairing guide does not block recv loop', async () => {
  let attempt = 0;
  let releaseGuide;
  const guidePending = new Promise((resolve) => {
    releaseGuide = resolve;
  });

  const h = createHarness({
    onInbound: (input) => {
      attempt += 1;
      if (attempt === 1) {
        throw new Error('transient_sqlite_busy');
      }
      if (input.externalMessageId === 'm-pair') {
        return { outcome: 'pairing_required' };
      }
      return { outcome: 'accepted', sequence: attempt, feedbackStage: 'accepted' };
    },
    onHttp: async (req) => {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/messages')) {
        await guidePending;
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ id: 'guide-1' }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock.sent.some((p) => p.op === 2));
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { user: { id: 'bot-999', username: 'MakaBot' }, session_id: 'sess-1' },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    // 1. Transient submitInbound error must NOT close sock
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-err', channel_id: 'dm-1', content: 'first', author: { id: 'u-1' } },
    });
    // 2. pairing_required triggers slow async pairing guide
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 3,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-pair', channel_id: 'dm-1', content: 'need pair', author: { id: 'u-2' } },
    });
    // 3. Subsequent message must STILL be processed on the SAME socket even while guide POST is in-flight!
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 4,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-after', channel_id: 'dm-1', content: 'unblocked', author: { id: 'u-3' } },
    });

    await waitFor(() => h.inbounds.some((m) => m.externalMessageId === 'm-after'));
    assert.equal(h.wsServer.connections.length, 1);
    assert.equal(sock.closed, false);
    releaseGuide();
  } finally {
    releaseGuide();
    await h.coordinator.cleanup();
  }
});

test('Inbound dedup skips replayed message IDs without caching backpressure, and cleanup settles immediately on hanging remote fetch', async () => {
  let backpressuredOnce = false;
  const h = createHarness({
    onInbound: (input) => {
      if (input.externalMessageId === 'm-bp' && !backpressuredOnce) {
        backpressuredOnce = true;
        return { outcome: 'backpressure' };
      }
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
  });

  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock.sent.some((p) => p.op === 2));
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { user: { id: 'bot-999', username: 'MakaBot' }, session_id: 'sess-dedup' },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    const dupPayload = {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-dup', channel_id: 'dm-1', content: 'once', author: { id: 'u-1' } },
    };
    h.wsServer.pushJson(sock.socketId, dupPayload);
    h.wsServer.pushJson(sock.socketId, { ...dupPayload, s: 3 });

    const bpPayload = {
      op: 0,
      s: 4,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-bp', channel_id: 'dm-1', content: 'retry me', author: { id: 'u-1' } },
    };
    h.wsServer.pushJson(sock.socketId, bpPayload);
    h.wsServer.pushJson(sock.socketId, { ...bpPayload, s: 5 });

    await waitFor(() => h.inbounds.filter((m) => m.externalMessageId === 'm-bp').length === 2);
    assert.equal(h.inbounds.filter((m) => m.externalMessageId === 'm-dup').length, 1);
  } finally {
    await h.coordinator.cleanup();
  }

  let releaseFetch = () => {};
  const hanging = createHarness({
    onHttp: () =>
      new Promise((resolve) => {
        releaseFetch = () =>
          resolve({ status: 500, ok: false, headers: {}, body: '{"message":"aborted"}' });
      }),
  });
  hanging.coordinator.start();
  let guardTimer = null;
  try {
    await waitFor(() => hanging.httpCalls.length === 1);
    let settled = false;
    await Promise.race([
      hanging.coordinator.cleanup().then(() => {
        settled = true;
      }),
      new Promise((_, reject) => {
        guardTimer = setTimeout(
          () => reject(new Error('cleanup blocked on hanging remote fetch')),
          250,
        );
      }),
    ]);
    assert.equal(settled, true);
  } finally {
    if (guardTimer !== null) clearTimeout(guardTimer);
    releaseFetch();
    await hanging.coordinator.cleanup();
  }
});

test('Accepted inbound wakes idle outbox poll immediately without truncating active 429 Retry-After backoff', async () => {
  const postTimes = [];
  const h = createHarness({
    coordinatorOptions: {
      outboxIdlePollMs: 5_000,
      minRetryAfterMs: 100,
    },
    onHttp: async (req) => {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/messages')) {
        postTimes.push(Date.now());
        if (postTimes.length === 1) {
          return {
            status: 429,
            ok: false,
            headers: {},
            body: JSON.stringify({ retry_after: 0.12 }),
          };
        }
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ id: 'sent-429-ok' }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  h.coordinator.start();
  try {
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      d: { heartbeat_interval: 60_000 },
      s: null,
      t: null,
    });
    await waitFor(() => sock.sent.some((p) => p.op === 2));
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { user: { id: 'bot-999', username: 'MakaBot' }, session_id: 'sess-wake' },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    await waitFor(() => h.outboxPulls >= 1);
    await Promise.resolve();

    h.outboxQueue.push({
      id: 91,
      accountId: ACCOUNT_ID,
      generation: 1,
      inboxSequence: 1,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'dm-1',
      senderId: 'u-1',
      replyTarget: { channelId: 'dm-1', guildId: null, messageId: 'm-1' },
      text: 'rate limited reply',
      attempts: 0,
      updatedAt: 1000,
    });

    const wakeStartedAt = Date.now();
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-wake-1', channel_id: 'dm-1', content: 'wake idle poll', author: { id: 'u-1' } },
    });

    await waitFor(() => postTimes.length === 1);
    assert.ok(
      postTimes[0] - wakeStartedAt < 1_000,
      `expected immediate outbox poll wakeup, got ${postTimes[0] - wakeStartedAt}ms`,
    );

    // Send another accepted inbound while parked in 429 retry_after (120ms); backoff must not be truncated.
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 3,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-wake-2', channel_id: 'dm-1', content: 'do not break 429', author: { id: 'u-1' } },
    });
    await waitFor(() => h.inbounds.length === 2);
    await waitFor(() => h.outboxAcks.length === 1);

    assert.equal(postTimes.length, 2);
    assert.equal(h.outboxAcks[0].outcome, 'delivered');
    assert.ok(
      postTimes[1] - postTimes[0] >= 90,
      `expected 429 retry_after backoff >= 90ms, got ${postTimes[1] - postTimes[0]}ms`,
    );
  } finally {
    await h.coordinator.cleanup();
  }
});

test('ack reaction PUTs 👀 on Accepted, DELETEs on Completed, and tolerates 403 Missing Permissions without blocking delivery', async () => {
  const reactionReqs = [];
  const postedMessages = [];
  const outboxQueue = [];
  const feedbackQueue = [];

  const h = createHarness({
    outboxQueue,
    feedbackQueue,
    onHttp(req) {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/users/@me')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ id: 'bot-1', username: 'maka', discriminator: '0' }),
        };
      }
      if (req.url.includes('/reactions/%F0%9F%91%80/@me')) {
        reactionReqs.push({ method: req.method, url: req.url });
        if (req.url.includes('/messages/m-ack-2/')) {
          return {
            status: 403,
            ok: false,
            headers: {},
            body: JSON.stringify({ code: 50013, message: 'Missing Permissions' }),
          };
        }
        return { status: 204, ok: true, headers: {}, body: '' };
      }
      if (req.method === 'POST' && req.url.endsWith('/messages')) {
        postedMessages.push(JSON.parse(req.body ?? '{}'));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ id: 'out-1' }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  try {
    h.coordinator.start();
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      s: null,
      t: null,
      d: { heartbeat_interval: 60_000 },
    });
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { session_id: 'sess-1', user: { id: 'bot-1', username: 'maka' } },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-ack-1', channel_id: 'dm-1', content: 'hello', author: { id: 'u-1' } },
    });
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 3,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-ack-2', channel_id: 'dm-2', content: 'no perms', author: { id: 'u-2' } },
    });
    await waitFor(() => reactionReqs.length >= 2);

    outboxQueue.push({
      id: 501,
      accountId: ACCOUNT_ID,
      generation: 1,
      inboxSequence: 2,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'dm-2',
      senderId: 'u-2',
      replyTarget: { channelId: 'dm-2', guildId: null, messageId: 'm-ack-2' },
      text: 'Reply delivered despite 403 reaction',
      attempts: 0,
      updatedAt: 2,
    });
    feedbackQueue.push(
      {
        sequence: 1,
        conversationId: 'dm-1',
        senderId: 'u-1',
        replyTarget: { channelId: 'dm-1', guildId: null, messageId: 'm-ack-1' },
        stage: 'completed',
        updatedAt: 2,
      },
      {
        sequence: 2,
        conversationId: 'dm-2',
        senderId: 'u-2',
        replyTarget: { channelId: 'dm-2', guildId: null, messageId: 'm-ack-2' },
        stage: 'completed',
        updatedAt: 3,
      },
    );
    await waitFor(() => h.outboxAcks.length >= 1 && reactionReqs.length >= 3);

    assert.equal(reactionReqs[0].method, 'PUT');
    assert.ok(reactionReqs[0].url.includes('/messages/m-ack-1/reactions/%F0%9F%91%80/@me'));
    assert.equal(reactionReqs[1].method, 'PUT');
    assert.ok(reactionReqs[1].url.includes('/messages/m-ack-2/reactions/%F0%9F%91%80/@me'));
    assert.equal(reactionReqs[2].method, 'DELETE');
    assert.ok(reactionReqs[2].url.includes('/messages/m-ack-1/reactions/%F0%9F%91%80/@me'));
    assert.equal(postedMessages.length, 1);
    assert.equal(postedMessages[0].content, 'Reply delivered despite 403 reaction');
    assert.equal(
      h.statuses.some((s) => s.status === 'error'),
      false,
    );
  } finally {
    await h.coordinator.cleanup();
  }
});

test('ack reaction skips PUT 👀 when Completed feedback arrives before submitInbound resolves', async () => {
  const reactionReqs = [];
  const feedbackQueue = [];
  let resolveInbound;

  const h = createHarness({
    feedbackQueue,
    onInbound() {
      return new Promise((resolve) => {
        resolveInbound = () =>
          resolve({ outcome: 'accepted', sequence: 88, feedbackStage: 'accepted' });
      });
    },
    onHttp(req) {
      if (req.url.endsWith('/gateway/bot')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ url: 'wss://gateway.discord.gg' }),
        };
      }
      if (req.url.endsWith('/users/@me')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ id: 'bot-1', username: 'maka', discriminator: '0' }),
        };
      }
      if (req.url.includes('/reactions/%F0%9F%91%80/@me')) {
        reactionReqs.push(req);
        return { status: 204, ok: true, headers: {}, body: '' };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  });

  try {
    h.coordinator.start();
    await waitFor(() => h.wsServer.connections.length === 1);
    const sock = h.wsServer.connections[0];
    h.wsServer.pushJson(sock.socketId, {
      op: 10,
      s: null,
      t: null,
      d: { heartbeat_interval: 60_000 },
    });
    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 1,
      t: 'READY',
      d: { session_id: 'sess-race', user: { id: 'bot-1', username: 'maka' } },
    });
    await waitFor(() => h.statuses.some((s) => s.status === 'connected'));

    h.wsServer.pushJson(sock.socketId, {
      op: 0,
      s: 2,
      t: 'MESSAGE_CREATE',
      d: { id: 'm-race-1', channel_id: 'dm-1', content: '/baka', author: { id: 'u-1' } },
    });
    await waitFor(() => Boolean(resolveInbound));

    feedbackQueue.push({
      sequence: 88,
      conversationId: 'dm-1',
      senderId: 'u-1',
      replyTarget: { channelId: 'dm-1', guildId: null, messageId: 'm-race-1' },
      stage: 'completed',
      updatedAt: 2,
    });
    await waitFor(() => h.feedbackAcks.some((a) => a.throughSequence >= 88));

    resolveInbound();
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(reactionReqs.length, 0);
  } finally {
    await h.coordinator.cleanup();
  }
});
