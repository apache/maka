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
    botOutboxSequence: 1,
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
