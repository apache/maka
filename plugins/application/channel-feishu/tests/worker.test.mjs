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

const pbbp2 = await loadPluginModule('pbbp2.ts');
const protocol = await loadPluginModule('protocol.ts');
const workerMod = await loadPluginModule('worker.ts');

function createMockWsHub() {
  let nextSocketId = 1;
  const sockets = new Map();
  const connects = [];
  const sentFrames = [];
  const closes = [];

  const getSocket = (socketId) => {
    const s = sockets.get(socketId);
    if (!s) throw new Error(`unknown socket ${socketId}`);
    return s;
  };

  const client = {
    async connect(url) {
      const socketId = nextSocketId++;
      const sock = {
        socketId,
        url,
        closed: false,
        queue: [],
        waiter: null,
      };
      sockets.set(socketId, sock);
      connects.push({ socketId, url });
      return { socketId, protocol: null };
    },
    async send(socketId, data, binary) {
      const sock = getSocket(socketId);
      if (sock.closed) throw new Error('socket closed');
      const frame = binary ? pbbp2.decodeFrame(pbbp2.base64ToBytes(data)) : null;
      sentFrames.push({ socketId, binary, data, frame });
    },
    async recv(socketId) {
      const sock = getSocket(socketId);
      if (sock.queue.length > 0) {
        return sock.queue.shift();
      }
      if (sock.closed) {
        return { kind: 'closed', code: 1000, reason: 'closed' };
      }
      return await new Promise((resolve) => {
        sock.waiter = resolve;
      });
    },
    async close(socketId, code, reason) {
      closes.push({ socketId, code, reason });
      const sock = sockets.get(socketId);
      if (!sock || sock.closed) return;
      sock.closed = true;
      if (sock.waiter) {
        const w = sock.waiter;
        sock.waiter = null;
        w({ kind: 'closed', code: code ?? null, reason: reason ?? 'closing' });
      }
    },
  };

  const pushFrame = (socketId, frame) => {
    const sock = getSocket(socketId);
    const msg = {
      kind: 'binary',
      data: pbbp2.bytesToBase64(pbbp2.encodeFrame(frame)),
    };
    if (sock.waiter) {
      const w = sock.waiter;
      sock.waiter = null;
      w(msg);
    } else {
      sock.queue.push(msg);
    }
  };

  const simulateDrop = (socketId, code = 1006, reason = 'dropped') => {
    const sock = getSocket(socketId);
    sock.closed = true;
    const msg = { kind: 'closed', code, reason };
    if (sock.waiter) {
      const w = sock.waiter;
      sock.waiter = null;
      w(msg);
    } else {
      sock.queue.push(msg);
    }
  };

  return { client, connects, sentFrames, closes, pushFrame, simulateDrop };
}

async function waitFor(predicate, timeoutMs = 2_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error('timed out waiting for condition');
}

function makeAccount(overrides = {}) {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    revision: 1,
    generation: 1,
    installationId: ['bot'],
    providerPackage: 'maka.channel.feishu',
    channelKind: 'feishu',
    enabled: true,
    config: {
      label: 'Feishu Bot',
      appId: 'cli_test_app',
      domain: 'feishu',
      chatScope: 'p2p',
    },
    credentialConfigured: true,
    status: 'stopped',
    updatedAt: 100,
    ...overrides,
  };
}

function makeInboundEventFrame(seqId, messageId, eventId, text, extra = {}) {
  const payload = new TextEncoder().encode(
    JSON.stringify({
      schema: '2.0',
      header: { event_id: eventId, event_type: 'im.message.receive_v1' },
      event: {
        sender: {
          sender_id: { open_id: extra.senderId ?? 'ou_alice' },
          sender_type: 'user',
        },
        message: {
          message_id: messageId,
          chat_id: extra.chatId ?? 'oc_chat_1',
          chat_type: extra.chatType ?? 'p2p',
          message_type: 'text',
          content: JSON.stringify({ text }),
          ...(extra.mentions ? { mentions: extra.mentions } : {}),
        },
      },
    }),
  );
  return {
    seqId,
    logId: 1000n + seqId,
    service: 449087,
    method: pbbp2.FRAME_METHOD_DATA,
    headers: [
      { key: 'type', value: 'event' },
      { key: 'message_id', value: messageId },
      { key: 'sum', value: '1' },
      { key: 'seq', value: '0' },
    ],
    payload,
  };
}

test('worker sends immediate 200 ACK before submitInbound resolves, handles ping/pong, pairing_required, reconnect, and clean stop', async () => {
  const wsHub = createMockWsHub();
  const statuses = [];
  const submitted = [];
  const httpCalls = [];

  let releaseSubmit;
  const submitBlocked = new Promise((resolve) => {
    releaseSubmit = resolve;
  });

  let accounts = [makeAccount()];
  let admissionMode = 'accepted';

  const runtime = {
    async listWorkerAccounts() {
      return accounts;
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_top_secret'),
        generation: 1,
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail: detail ?? null });
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      submitted.push(input);
      if (submitted.length === 1) {
        await submitBlocked;
      }
      if (admissionMode === 'pairing_required') {
        return { outcome: 'pairing_required' };
      }
      return { outcome: 'accepted', sequence: submitted.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      httpCalls.push(req);
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-live-1', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            bot: { app_name: 'Maka Feishu', open_id: 'ou_bot_99' },
          }),
        };
      }
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=449087',
              ClientConfig: {
                PingInterval: 0.03,
                ReconnectInterval: 1,
                ReconnectNonce: 0,
                ReconnectCount: -1,
              },
            },
          }),
        };
      }
      if (req.url.includes('/open-apis/im/v1/messages/')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, data: { message_id: 'om_reply_pair' } }),
        };
      }
      throw new Error(`unexpected HTTP ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 5_000,
    backoffBaseMs: 25,
    backoffMaxMs: 50,
    minPingIntervalMs: 20,
    pairingNoticeCooldownMs: 60_000,
  });

  try {
    await coordinator.reconcileNow();
    await waitFor(() => wsHub.connects.length === 1);
    await waitFor(() => statuses.some((s) => s.status === 'connected'));

    // Verify periodic binary ping frame is sent
    await waitFor(() =>
      wsHub.sentFrames.some(
        (f) =>
          f.binary &&
          f.frame?.method === pbbp2.FRAME_METHOD_CONTROL &&
          pbbp2.getHeaderValue(f.frame.headers, 'type') === 'ping' &&
          f.frame.service === 449087,
      ),
    );

    // Send pong with updated PingInterval
    wsHub.pushFrame(1, {
      seqId: 1n,
      logId: 0n,
      service: 449087,
      method: pbbp2.FRAME_METHOD_CONTROL,
      headers: [{ key: 'type', value: 'pong' }],
      payload: new TextEncoder().encode(JSON.stringify({ PingInterval: 60 })),
    });

    // Push TWO inbound events while submitInbound is blocked: BOTH must receive immediate 200 ACK!
    const hugeText = '汉'.repeat(30_000); // 90,000 UTF-8 bytes > 64 KiB
    wsHub.pushFrame(1, makeInboundEventFrame(99n, 'om_1', 'evt_1', hugeText));
    wsHub.pushFrame(1, makeInboundEventFrame(100n, 'om_1', 'evt_1', hugeText));
    await waitFor(
      () =>
        wsHub.sentFrames.some(
          (f) => f.binary && f.frame?.method === pbbp2.FRAME_METHOD_DATA && f.frame.seqId === 99n,
        ) &&
        wsHub.sentFrames.some(
          (f) => f.binary && f.frame?.method === pbbp2.FRAME_METHOD_DATA && f.frame.seqId === 100n,
        ),
    );
    const ackSent = wsHub.sentFrames.find(
      (f) => f.binary && f.frame?.method === pbbp2.FRAME_METHOD_DATA && f.frame.seqId === 99n,
    );
    assert.deepEqual(JSON.parse(new TextDecoder().decode(ackSent.frame.payload)), { code: 200 });

    // Unblock submitInbound: verify truncated <= 64 KiB UTF-8, replyTarget, and dedup of duplicate evt_1
    releaseSubmit();
    await waitFor(() => submitted.length === 1);
    assert.ok(new TextEncoder().encode(submitted[0].text).byteLength <= 64 * 1024);
    assert.deepEqual(submitted[0].replyTarget, {
      chatId: 'oc_chat_1',
      receiveIdType: 'chat_id',
      messageId: 'om_1',
      chatType: 'p2p',
    });
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(submitted.length, 1);

    // pairing_required sends pairing guidance reply
    admissionMode = 'pairing_required';
    wsHub.pushFrame(
      1,
      makeInboundEventFrame(101n, 'om_2', 'evt_2', 'who are you', { senderId: 'ou_stranger' }),
    );
    await waitFor(() =>
      httpCalls.some((c) => c.url.includes('/open-apis/im/v1/messages/om_2/reply')),
    );
    const pairReplyCall = httpCalls.find((c) =>
      c.url.includes('/open-apis/im/v1/messages/om_2/reply'),
    );
    assert.ok(JSON.parse(pairReplyCall.body).content.includes('not paired'));

    // Simulate WS drop -> automatic reconnect
    wsHub.simulateDrop(1, 1006, 'network_lost');
    await waitFor(() => wsHub.connects.length === 2);
    assert.ok(statuses.some((s) => s.status === 'reconnecting'));

    // Disable account -> worker stops and closes active WS socket cleanly
    accounts = [];
    await coordinator.reconcileNow();
    assert.equal(coordinator.activeWorkerCount(), 0);
    assert.ok(wsHub.closes.some((c) => c.socketId === 2));
  } finally {
    await coordinator.cleanup();
  }
});

test('worker delivers multi-chunk outbox messages with retry resume and feedback ack', async () => {
  const wsHub = createMockWsHub();
  const sentBodies = [];
  const acks = [];
  const feedbackAcks = [];
  let failSecondChunkOnce = true;

  const outboxItem = {
    id: 77,
    accountId: '11111111-1111-4111-8111-111111111111',
    generation: 1,
    bakaOutboxSequence: 1,
    chunkIndex: 0,
    conversationId: 'oc_chat_1',
    senderId: 'ou_alice',
    replyTarget: {
      chatId: 'oc_chat_1',
      receiveIdType: 'chat_id',
      messageId: 'om_1',
      chatType: 'p2p',
    },
    text: '🚀'.repeat(12), // with maxOutboundCodePoints=5 -> 3 chunks (5, 5, 2)
    attempts: 0,
    updatedAt: 100,
  };
  let delivered = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_123'),
        generation: 1,
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      return {
        kind: 'ready',
        items: delivered ? [] : [outboxItem],
        feedback:
          feedbackAcks.length === 0
            ? [
                {
                  sequence: 5,
                  conversationId: 'oc_chat_1',
                  senderId: 'ou_alice',
                  replyTarget: {},
                  stage: 'completed',
                  updatedAt: 100,
                },
              ]
            : [],
      };
    },
    async ackOutbox(input) {
      acks.push(input);
      if (input.outcome === 'delivered') delivered = true;
      return {
        kind: 'updated',
        status: input.outcome === 'delivered' ? 'delivered' : 'pending',
        attempts: acks.length,
      };
    },
    async ackFeedback(_id, _gen, seq) {
      feedbackAcks.push(seq);
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-outbox', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ code: 0, bot: {} }) };
      }
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=1',
              ClientConfig: { PingInterval: 120 },
            },
          }),
        };
      }
      if (req.url.includes('/open-apis/im/v1/messages?receive_id_type=chat_id')) {
        const body = JSON.parse(req.body);
        if (body.uuid === 'maka-77-1' && failSecondChunkOnce) {
          failSecondChunkOnce = false;
          return { status: 503, ok: false, headers: {}, body: 'service unavailable' };
        }
        sentBodies.push(body);
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, data: { message_id: 'om_out' } }),
        };
      }
      throw new Error(`unexpected url ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client, {
    outboxIdlePollMs: 20,
    outboxBusyPollMs: 10,
    maxOutboundCodePoints: 5,
  });

  try {
    await coordinator.reconcileNow();
    await waitFor(() => delivered);

    assert.deepEqual(feedbackAcks, [5]);
    assert.deepEqual(
      acks.map((a) => a.outcome),
      ['retryable_failure', 'delivered'],
    );
    // Chunk 0 was NOT re-sent after chunk 1 transiently failed!
    assert.deepEqual(
      sentBodies.map((b) => b.uuid),
      ['maka-77-0', 'maka-77-1', 'maka-77-2'],
    );
    assert.deepEqual(
      sentBodies.map((b) => JSON.parse(b.content).text),
      ['🚀'.repeat(5), '🚀'.repeat(5), '🚀'.repeat(2)],
    );
  } finally {
    await coordinator.cleanup();
  }
});

test('coordinator testConnection supports both direct draft credentials and Vault-stored account credentials without leaking secret', async () => {
  const wsHub = createMockWsHub();
  const account = makeAccount();
  const runtime = {
    async listWorkerAccounts() {
      return [account];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('vault_secret_xyz'),
        generation: 1,
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  let lastSecretSent = '';
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        const parsed = JSON.parse(req.body);
        lastSecretSent = parsed.app_secret;
        if (parsed.app_secret === 'bad_secret_999') {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ code: 10014, msg: 'invalid app_secret bad_secret_999' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-ok', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        const isDraft = lastSecretSent === 'draft_secret_ok';
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            bot: isDraft
              ? { app_name: 'Draft Bot', open_id: 'ou_draft' }
              : { app_name: 'Eng Bot', open_id: 'ou_eng' },
          }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client);
  try {
    // Test using Vault secret via accountId
    const resVault = await coordinator.testConnection({ accountId: account.id, generation: 1 });
    assert.equal(resVault.ok, true);
    assert.equal(resVault.botName, 'Eng Bot');
    assert.equal(resVault.botOpenId, 'ou_eng');
    assert.equal(lastSecretSent, 'vault_secret_xyz');

    // Refuses Vault exfiltration when domain/baseUrl/appId is overridden without explicit appSecret
    lastSecretSent = '';
    const resOverride = await coordinator.testConnection({
      accountId: account.id,
      domain: 'custom',
      baseUrl: 'https://attacker.example.com',
    });
    assert.equal(resOverride.ok, false);
    assert.equal(resOverride.errorCode, 'secret_required_for_override');
    assert.equal(lastSecretSent, '');

    // Refuses unknown/disabled account without explicit appSecret
    const resUnknown = await coordinator.testConnection({
      accountId: '99999999-9999-4999-8999-999999999999',
      generation: 1,
    });
    assert.equal(resUnknown.ok, false);
    assert.equal(resUnknown.errorCode, 'account_unavailable');

    // Draft appSecret test on an existing accountId MUST NOT overwrite persisted accountProfiles
    const resDraft = await coordinator.testConnection({
      accountId: account.id,
      appId: 'cli_draft_other',
      appSecret: 'draft_secret_ok',
      domain: 'feishu',
    });
    assert.equal(resDraft.ok, true);
    assert.deepEqual(coordinator.accountProfiles().profiles, [
      { accountId: account.id, botName: 'Eng Bot', botOpenId: 'ou_eng' },
    ]);

    // Test failure redacts secret
    const resBad = await coordinator.testConnection({
      appId: 'cli_test',
      appSecret: 'bad_secret_999',
      domain: 'lark',
    });
    assert.equal(resBad.ok, false);
    assert.equal(resBad.baseUrl, 'https://open.larksuite.com');
    assert.equal(resBad.message.includes('bad_secret_999'), false);
  } finally {
    await coordinator.cleanup();
  }
});

function createFakeTimers(initialNow = 100_000) {
  let now = initialNow;
  let nextId = 1;
  const scheduled = new Map();

  const timers = {
    now: () => now,
    random: () => 0.5,
    setTimeout(fn, ms) {
      const id = nextId++;
      scheduled.set(id, { at: now + Math.max(0, ms), fn });
      return id;
    },
    clearTimeout(id) {
      scheduled.delete(id);
    },
  };

  async function flushMicrotasks() {
    for (let i = 0; i < 40; i++) {
      await Promise.resolve();
    }
  }

  async function advance(ms) {
    const target = now + ms;
    while (true) {
      let nextEntry = null;
      for (const [id, item] of scheduled.entries()) {
        if (item.at <= target && (!nextEntry || item.at < nextEntry.at)) {
          nextEntry = { id, ...item };
        }
      }
      if (!nextEntry) break;
      scheduled.delete(nextEntry.id);
      now = nextEntry.at;
      nextEntry.fn();
      await flushMicrotasks();
    }
    now = target;
    await flushMicrotasks();
  }

  return { timers, advance, flushMicrotasks };
}

function createWorkerWithFakeTimers(submitInbound) {
  const wsHub = createMockWsHub();
  const { timers, advance, flushMicrotasks } = createFakeTimers(100_000);
  const statuses = [];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_pong_test'),
        generation: 1,
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail: detail ?? null });
      return { kind: 'applied' };
    },
    submitInbound,
    async pullOutbox() {
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-pong', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, bot: { app_name: 'PongBot', open_id: 'ou_bot' } }),
        };
      }
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=42',
              ClientConfig: { PingInterval: 10 },
            },
          }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(
    runtime,
    http,
    wsHub.client,
    {
      minPingIntervalMs: 5_000,
      backoffBaseMs: 1_000,
      backoffMaxMs: 2_000,
      outboxIdlePollMs: 60_000,
    },
    timers,
  );

  return { coordinator, wsHub, statuses, advance, flushMicrotasks };
}

test('worker deduplicates only admitted events and messages across redelivery', async () => {
  const attempts = [];
  const { coordinator, wsHub, flushMicrotasks } = createWorkerWithFakeTimers(async ({ text }) => {
    attempts.push(text);
    if (attempts.length === 1) throw new Error('temporary admission failure');
    if (attempts.length === 2) return { outcome: 'backpressure' };
    return { outcome: 'accepted', sequence: attempts.length, feedbackStage: 'accepted' };
  });
  try {
    await coordinator.reconcileNow();
    await flushMicrotasks();
    const send = (seq, message, event) =>
      wsHub.pushFrame(1, makeInboundEventFrame(seq, message, event, String(seq)));
    send(1n, 'm1', 'a'); // Throws.
    send(2n, 'm1', 'a'); // Retry receives backpressure.
    send(3n, 'm1', 'b'); // Fresh event, same message, accepted.
    send(4n, 'm1', 'c'); // Duplicate message must not reserve event c.
    send(5n, 'm2', 'b'); // Duplicate event.
    send(6n, 'm2', 'c');
    send(7n, 'sentinel', 'end');
    await waitFor(() => attempts.includes('7'));
    assert.deepEqual(attempts, ['1', '2', '3', '6', '7']);
  } finally {
    await coordinator.cleanup();
  }
});

test('worker closes half-open WebSocket with pong_timeout and reconnects, and stays alive when pong arrives', async () => {
  const { coordinator, wsHub, statuses, advance, flushMicrotasks } = createWorkerWithFakeTimers(
    async () => ({ outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' }),
  );
  try {
    await coordinator.reconcileNow();
    await flushMicrotasks();
    assert.equal(wsHub.connects.length, 1);

    // First ping sent at +10s
    await advance(10_000);
    const pingsOnSocket1 = wsHub.sentFrames.filter(
      (f) =>
        f.socketId === 1 &&
        f.frame?.method === pbbp2.FRAME_METHOD_CONTROL &&
        pbbp2.getHeaderValue(f.frame.headers, 'type') === 'ping',
    );
    assert.equal(pingsOnSocket1.length, 1);

    // No pong arrives before next ping interval (+10s) -> closes socket 1 with 1011 pong_timeout
    await advance(10_000);
    assert.ok(
      wsHub.closes.some((c) => c.socketId === 1 && c.code === 1011 && c.reason === 'pong_timeout'),
    );
    assert.ok(statuses.some((s) => s.status === 'reconnecting' && s.detail === 'pong_timeout'));

    // Backoff elapses -> reconnects on socket 2
    await advance(2_000);
    assert.equal(wsHub.connects.length, 2);

    // On socket 2, ping #1 arrives at +10s and server answers with empty-payload pong
    await advance(10_000);
    wsHub.pushFrame(2, {
      seqId: 1n,
      logId: 0n,
      service: 42,
      method: pbbp2.FRAME_METHOD_CONTROL,
      headers: [{ key: 'type', value: 'pong' }],
    });
    await flushMicrotasks();

    // Advancing another 10s sends ping #2 instead of timing out socket 2
    await advance(10_000);
    const pingsOnSocket2 = wsHub.sentFrames.filter(
      (f) =>
        f.socketId === 2 &&
        f.frame?.method === pbbp2.FRAME_METHOD_CONTROL &&
        pbbp2.getHeaderValue(f.frame.headers, 'type') === 'ping',
    );
    assert.equal(pingsOnSocket2.length, 2);
    assert.equal(
      wsHub.closes.some((c) => c.socketId === 2),
      false,
    );
  } finally {
    await coordinator.cleanup();
  }
});

test('worker preserves logIdNew in 200 ACK and does not head-of-line block paired messages on slow pairing reply', async () => {
  const wsHub = createMockWsHub();
  const submitted = [];
  let releasePairingReply = null;
  let pairingReplyStarted = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_ack_pair'),
        generation: 1,
      };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      submitted.push(input);
      if (input.senderId === 'ou_stranger') {
        return { outcome: 'pairing_required' };
      }
      return { outcome: 'accepted', sequence: submitted.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-pair', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, bot: { app_name: 'AckBot', open_id: 'ou_bot' } }),
        };
      }
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=7',
              ClientConfig: { PingInterval: 120 },
            },
          }),
        };
      }
      if (req.url.includes('/open-apis/im/v1/messages/om_stranger/reply')) {
        pairingReplyStarted = true;
        await new Promise((resolve) => {
          releasePairingReply = resolve;
        });
        return { status: 500, ok: false, headers: {}, body: 'transient failure' };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client, {
    outboxIdlePollMs: 500,
  });

  try {
    await coordinator.reconcileNow();
    await waitFor(() => wsHub.connects.length === 1);

    // Push unpaired event carrying logIdNew and payloadEncoding, followed by a paired event
    const strangerFrame = {
      ...makeInboundEventFrame(201n, 'om_stranger', 'evt_stranger', 'hello', {
        senderId: 'ou_stranger',
      }),
      logIdNew: 'log-trace-201',
      payloadEncoding: 'gzip',
    };
    wsHub.pushFrame(1, strangerFrame);
    wsHub.pushFrame(
      1,
      makeInboundEventFrame(202n, 'om_alice', 'evt_alice', 'urgent question', {
        senderId: 'ou_alice',
      }),
    );

    // Verify 200 ACK preserves logIdNew and omits payloadEncoding
    await waitFor(() =>
      wsHub.sentFrames.some(
        (f) => f.binary && f.frame?.method === pbbp2.FRAME_METHOD_DATA && f.frame.seqId === 201n,
      ),
    );
    const ack201 = wsHub.sentFrames.find(
      (f) => f.binary && f.frame?.method === pbbp2.FRAME_METHOD_DATA && f.frame.seqId === 201n,
    );
    assert.equal(ack201.frame.logIdNew, 'log-trace-201');
    assert.equal(ack201.frame.payloadEncoding, undefined);

    // Paired message from ou_alice MUST be submitted while ou_stranger's pairing reply is still hung!
    await waitFor(() => submitted.some((s) => s.senderId === 'ou_alice'));
    assert.equal(pairingReplyStarted, true);
    assert.deepEqual(
      submitted.map((s) => s.senderId),
      ['ou_stranger', 'ou_alice'],
    );

    // Releasing the failing pairing reply causes no crash
    releasePairingReply?.();
    await new Promise((r) => setTimeout(r, 20));
  } finally {
    releasePairingReply?.();
    await coordinator.cleanup();
  }
});

test('cold-start botInfo failure recovers on first group @Bot message without delaying p2p', async () => {
  const wsHub = createMockWsHub();
  const { timers, advance, flushMicrotasks } = createFakeTimers(200_000);
  const submitted = [];
  let botInfoCalls = 0;

  const account = makeAccount({
    config: {
      label: 'Group Bot',
      appId: 'cli_test_app',
      domain: 'feishu',
      chatScope: 'p2p_and_group_mentions',
    },
  });

  const runtime = {
    async listWorkerAccounts() {
      return [account];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_group_recover'),
        generation: 1,
      };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      submitted.push(input);
      return { outcome: 'accepted', sequence: submitted.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 't-grp', expire: 7200 }),
        };
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        botInfoCalls += 1;
        if (botInfoCalls === 1) {
          return { status: 503, ok: false, headers: {}, body: 'temporary outage' };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, bot: { app_name: 'GroupBot', open_id: 'ou_bot' } }),
        };
      }
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            data: {
              URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=9',
              ClientConfig: { PingInterval: 120 },
            },
          }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(
    runtime,
    http,
    wsHub.client,
    {
      botInfoRetryCooldownMs: 30_000,
      outboxIdlePollMs: 60_000,
    },
    timers,
  );

  try {
    await coordinator.reconcileNow();
    await flushMicrotasks();
    assert.equal(wsHub.connects.length, 1);
    assert.equal(botInfoCalls, 1);

    // Advance past 30s cooldown so botInfo retry is eligible
    await advance(31_000);

    // P2P message arrives first: accepted immediately WITHOUT calling bot/v3/info
    wsHub.pushFrame(1, makeInboundEventFrame(301n, 'om_p2p', 'evt_p2p', 'dm hi'));
    await flushMicrotasks();
    assert.equal(submitted.length, 1);
    assert.equal(submitted[0].text, 'dm hi');
    assert.equal(botInfoCalls, 1);

    // First group @Bot message arrives: awaits bot/v3/info recovery and is NOT dropped
    wsHub.pushFrame(
      1,
      makeInboundEventFrame(302n, 'om_grp', 'evt_grp', '@_user_1 summarize sprint', {
        chatId: 'oc_group_1',
        chatType: 'group',
        mentions: [{ key: '@_user_1', id: { open_id: 'ou_bot' }, name: 'GroupBot' }],
      }),
    );
    await flushMicrotasks();
    assert.equal(botInfoCalls, 2);
    assert.equal(submitted.length, 2);
    assert.equal(submitted[1].text, 'summarize sprint');
  } finally {
    await coordinator.cleanup();
  }
});

test('worker downloads inbound Feishu image/file via putMedia and delivers outbound image/file attachments', async () => {
  const { timers, flushMicrotasks } = createFakeTimers();
  const wsHub = createMockWsHub();
  const submitted = [];
  const uploadedEndpoints = [];
  const sentMessages = [];
  const acks = [];
  let pulledOnce = false;

  const imgB64 = Buffer.from('PNG-BYTES').toString('base64');
  const pdfB64 = Buffer.from('%PDF-BYTES').toString('base64');

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeFeishuCredential('sec_media'),
        generation: 1,
      };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async putMedia(input) {
      return {
        kind: 'stored',
        attachment: {
          mediaId: 'fs-in-1',
          name: input.name,
          mimeType: input.mimeType,
          bytes: Buffer.from(input.dataBase64, 'base64').byteLength,
          kind: input.mimeType.startsWith('image/') ? 'image' : 'file',
        },
      };
    },
    async getMedia(_id, _gen, mediaId) {
      if (mediaId === 'fs-out-img') {
        return {
          kind: 'ready',
          attachment: {
            mediaId,
            name: 'plot.png',
            mimeType: 'image/png',
            bytes: 9,
            kind: 'image',
          },
          dataBase64: imgB64,
        };
      }
      return {
        kind: 'ready',
        attachment: {
          mediaId,
          name: 'spec.pdf',
          mimeType: 'application/pdf',
          bytes: 10,
          kind: 'file',
        },
        dataBase64: pdfB64,
      };
    },
    async submitInbound(input) {
      submitted.push(input);
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (!pulledOnce) {
        pulledOnce = true;
        return {
          kind: 'ready',
          items: [
            {
              id: 701,
              accountId: 'acc-1',
              generation: 1,
              inboxSequence: 1,
              bakaOutboxSequence: 1,
              chunkIndex: 0,
              conversationId: 'oc_chat_1',
              senderId: 'ou_sender_1',
              replyTarget: {
                chatId: 'oc_chat_1',
                receiveIdType: 'chat_id',
                messageId: 'om_img_1',
                chatType: 'p2p',
              },
              text: 'Attached deliverables',
              attachments: [
                {
                  mediaId: 'fs-out-img',
                  name: 'plot.png',
                  mimeType: 'image/png',
                  bytes: 9,
                  kind: 'image',
                },
                {
                  mediaId: 'fs-out-pdf',
                  name: 'spec.pdf',
                  mimeType: 'application/pdf',
                  bytes: 10,
                  kind: 'file',
                },
              ],
              attempts: 0,
              updatedAt: 1000,
            },
          ],
          feedback: [],
        };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox(input) {
      acks.push(input);
      return { kind: 'updated', status: 'delivered', attempts: 0 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const okJson = (payload) => ({
    status: 200,
    ok: true,
    headers: {},
    body: JSON.stringify(payload),
  });
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return okJson({
          code: 0,
          data: {
            URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=1',
            ClientConfig: { PingInterval: 120 },
          },
        });
      }
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return okJson({ code: 0, tenant_access_token: 't-media-tok', expire: 7200 });
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return okJson({ code: 0, bot: { app_name: 'MediaBot', open_id: 'ou_bot' } });
      }
      if (req.url.includes('/open-apis/im/v1/messages/om_img_1/resources/img_key_1')) {
        assert.equal(req.responseBinary, true);
        return {
          status: 200,
          ok: true,
          headers: { 'content-type': 'image/webp' },
          body: imgB64,
        };
      }
      if (req.url.endsWith('/open-apis/im/v1/images')) {
        assert.equal(req.bodyBinary, true);
        uploadedEndpoints.push('images');
        return okJson({ code: 0, data: { image_key: 'img_uploaded_1' } });
      }
      if (req.url.endsWith('/open-apis/im/v1/files')) {
        assert.equal(req.bodyBinary, true);
        uploadedEndpoints.push('files');
        return okJson({ code: 0, data: { file_key: 'file_uploaded_1' } });
      }
      if (req.url.includes('/reactions')) {
        return okJson({ code: 0, data: { reaction_id: 'rx_media_1' } });
      }
      if (req.url.includes('/open-apis/im/v1/messages')) {
        sentMessages.push(JSON.parse(req.body ?? '{}'));
        return okJson({ code: 0, data: { message_id: 'om_sent' } });
      }
      throw new Error(`unexpected url: ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(
    runtime,
    http,
    wsHub.client,
    { outboxIdlePollMs: 60_000 },
    timers,
  );

  try {
    await coordinator.reconcileNow();
    await flushMicrotasks();

    const imageEventPayload = new TextEncoder().encode(
      JSON.stringify({
        schema: '2.0',
        header: { event_id: 'evt_img_1', event_type: 'im.message.receive_v1' },
        event: {
          sender: { sender_type: 'user', sender_id: { open_id: 'ou_sender_1' } },
          message: {
            message_id: 'om_img_1',
            chat_id: 'oc_chat_1',
            chat_type: 'p2p',
            message_type: 'image',
            content: JSON.stringify({ image_key: 'img_key_1' }),
          },
        },
      }),
    );
    wsHub.pushFrame(1, {
      seqId: 501n,
      logId: 501n,
      service: 1,
      method: pbbp2.FRAME_METHOD_DATA,
      headers: [
        { key: 'type', value: 'event' },
        { key: 'message_id', value: 'om_img_1' },
        { key: 'sum', value: '1' },
        { key: 'seq', value: '0' },
      ],
      payload: imageEventPayload,
    });
    await flushMicrotasks();
    await flushMicrotasks();

    assert.equal(submitted.length, 1);
    assert.equal(submitted[0].text, '');
    assert.equal(submitted[0].attachments.length, 1);
    assert.equal(submitted[0].attachments[0].mimeType, 'image/webp');

    assert.deepEqual(uploadedEndpoints, ['images', 'files']);
    assert.equal(sentMessages.length, 3);
    assert.equal(sentMessages[0].msg_type, 'text');
    assert.equal(sentMessages[1].msg_type, 'image');
    assert.equal(sentMessages[2].msg_type, 'file');
    assert.equal(acks[0].outcome, 'delivered');
  } finally {
    await coordinator.cleanup();
  }
});

test('ack reaction posts OnIt on Accepted, deletes reaction_id on Completed, and degrades permission error without blocking delivery', async () => {
  const wsHub = createMockWsHub();
  const okJson = (payload) => ({
    status: 200,
    ok: true,
    headers: {},
    body: JSON.stringify(payload),
  });
  const reactionCalls = [];
  const sentMessages = [];
  const acks = [];
  const statuses = [];
  let seq = 0;
  let deliverCompleted = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount({ config: { appId: 'cli_rx', domain: 'feishu', chatScope: 'p2p' } })];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: JSON.stringify({ version: 1, appSecret: 'sec_rx' }),
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail });
      return { kind: 'applied' };
    },
    async submitInbound() {
      seq += 1;
      return { outcome: 'accepted', sequence: seq, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (!deliverCompleted) return { kind: 'ready', items: [], feedback: [] };
      deliverCompleted = false;
      return {
        kind: 'ready',
        items: [
          {
            id: 777,
            accountId: 'acc-1',
            generation: 1,
            inboxSequence: 2,
            bakaOutboxSequence: 1,
            chunkIndex: 0,
            conversationId: 'oc_2',
            senderId: 'ou_2',
            replyTarget: {
              chatId: 'oc_2',
              receiveIdType: 'chat_id',
              messageId: 'om_rx_2',
              chatType: 'p2p',
            },
            text: 'Delivered despite reaction permission error',
            attempts: 0,
            updatedAt: 2,
          },
        ],
        feedback: [
          {
            sequence: 1,
            conversationId: 'oc_1',
            senderId: 'ou_1',
            replyTarget: {
              chatId: 'oc_1',
              receiveIdType: 'chat_id',
              messageId: 'om_rx_1',
              chatType: 'p2p',
            },
            stage: 'completed',
            updatedAt: 2,
          },
          {
            sequence: 2,
            conversationId: 'oc_2',
            senderId: 'ou_2',
            replyTarget: {
              chatId: 'oc_2',
              receiveIdType: 'chat_id',
              messageId: 'om_rx_2',
              chatType: 'p2p',
            },
            stage: 'failed',
            updatedAt: 3,
          },
        ],
      };
    },
    async ackOutbox(input) {
      acks.push(input);
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return okJson({
          code: 0,
          data: {
            URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=1',
            ClientConfig: { PingInterval: 120 },
          },
        });
      }
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return okJson({ code: 0, tenant_access_token: 'tok-rx', expire: 7200 });
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return okJson({ code: 0, bot: { app_name: 'RxBot', open_id: 'ou_bot' } });
      }
      if (req.url.includes('/reactions')) {
        reactionCalls.push({
          method: req.method,
          url: req.url,
          body: req.body ? JSON.parse(req.body) : null,
        });
        if (req.method === 'POST' && req.url.includes('/om_rx_2/reactions')) {
          return {
            status: 403,
            ok: false,
            headers: {},
            body: JSON.stringify({ code: 99991672, msg: 'no reaction scope' }),
          };
        }
        return okJson({ code: 0, data: { reaction_id: 'rx_feishu_1' } });
      }
      if (req.url.includes('/open-apis/im/v1/messages')) {
        sentMessages.push(JSON.parse(req.body ?? '{}'));
        return okJson({ code: 0, data: { message_id: 'om_sent' } });
      }
      throw new Error(`unexpected ${req.method} ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client, {
    outboxIdlePollMs: 15,
  });
  try {
    await coordinator.reconcileNow();
    await waitFor(() => statuses.some((s) => s.status === 'connected'));

    wsHub.pushFrame(
      1,
      makeInboundEventFrame(601n, 'om_rx_1', 'evt_rx_1', 'hello 1', {
        chatId: 'oc_1',
        senderId: 'ou_1',
      }),
    );
    wsHub.pushFrame(
      1,
      makeInboundEventFrame(602n, 'om_rx_2', 'evt_rx_2', 'hello 2', {
        chatId: 'oc_2',
        senderId: 'ou_2',
      }),
    );
    await waitFor(() => reactionCalls.length >= 2);

    deliverCompleted = true;
    await waitFor(() => reactionCalls.length >= 3 && acks.length >= 1);

    assert.equal(reactionCalls.length, 3);
    assert.equal(reactionCalls[0].method, 'POST');
    assert.deepEqual(reactionCalls[0].body, { reaction_type: { emoji_type: 'OnIt' } });
    assert.equal(reactionCalls[1].method, 'POST');
    assert.ok(reactionCalls[1].url.includes('/om_rx_2/reactions'));
    assert.equal(reactionCalls[2].method, 'DELETE');
    assert.ok(reactionCalls[2].url.endsWith('/om_rx_1/reactions/rx_feishu_1'));
    assert.equal(sentMessages.length, 1);
    assert.equal(acks[0].outcome, 'delivered');
    assert.equal(
      statuses.some((s) => s.status === 'error'),
      false,
    );
  } finally {
    await coordinator.cleanup();
  }
});

test('ack reaction skips posting OnIt when Completed feedback arrives before submitInbound resolves', async () => {
  const wsHub = createMockWsHub();
  const okJson = (payload) => ({
    status: 200,
    ok: true,
    headers: {},
    body: JSON.stringify(payload),
  });
  const reactionCalls = [];
  const statuses = [];
  let resolveInbound;
  let completedAcked = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount({ config: { appId: 'cli_race', domain: 'feishu', chatScope: 'p2p' } })];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: JSON.stringify({ version: 1, appSecret: 'sec_race' }),
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail });
      return { kind: 'applied' };
    },
    async submitInbound() {
      return await new Promise((resolve) => {
        resolveInbound = () =>
          resolve({ outcome: 'accepted', sequence: 55, feedbackStage: 'accepted' });
      });
    },
    async pullOutbox() {
      if (resolveInbound && !completedAcked) {
        return {
          kind: 'ready',
          items: [],
          feedback: [
            {
              sequence: 55,
              conversationId: 'oc_1',
              senderId: 'ou_1',
              replyTarget: {
                chatId: 'oc_1',
                receiveIdType: 'chat_id',
                messageId: 'om_race_1',
                chatType: 'p2p',
              },
              stage: 'completed',
              updatedAt: 2,
            },
          ],
        };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback(_id, _gen, seq) {
      if (seq >= 55) completedAcked = true;
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/callback/ws/endpoint')) {
        return okJson({
          code: 0,
          data: {
            URL: 'wss://msg-frontier.feishu.cn/ws/v2?service_id=1',
            ClientConfig: { PingInterval: 120 },
          },
        });
      }
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return okJson({ code: 0, tenant_access_token: 'tok-race', expire: 7200 });
      }
      if (req.url.endsWith('/open-apis/bot/v3/info')) {
        return okJson({ code: 0, bot: { app_name: 'RaceBot', open_id: 'ou_bot' } });
      }
      if (req.url.includes('/reactions')) {
        reactionCalls.push(req);
        return okJson({ code: 0, data: { reaction_id: 'rx_should_not_fire' } });
      }
      throw new Error(`unexpected ${req.method} ${req.url}`);
    },
  };

  const coordinator = new workerMod.FeishuRuntimeCoordinator(runtime, http, wsHub.client, {
    outboxIdlePollMs: 10,
  });
  try {
    await coordinator.reconcileNow();
    await waitFor(() => statuses.some((s) => s.status === 'connected'));
    wsHub.pushFrame(
      1,
      makeInboundEventFrame(701n, 'om_race_1', 'evt_race_1', '/baka', {
        chatId: 'oc_1',
        senderId: 'ou_1',
      }),
    );
    await waitFor(() => Boolean(resolveInbound) && completedAcked);
    resolveInbound();
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(reactionCalls.length, 0);
  } finally {
    await coordinator.cleanup();
  }
});
