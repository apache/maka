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

const protocol = await loadPluginModule('protocol.ts');
const workerMod = await loadPluginModule('worker.ts');

const syntheticClientId = ['ding', 'worker', 'app', '01'].join('_');
const syntheticSecret = ['sec', 'worker', 'vault', '8888'].join('_');
const syntheticSecretAlt = ['sec', 'worker', 'draft', '7777'].join('_');
const syntheticToken = ['tok', 'worker', '1234'].join('_');
const syntheticTicket = ['tkt', 'worker', '5678'].join('_');

function createFakeTimers(initialNow = 1_000_000) {
  let now = initialNow;
  let nextId = 1;
  const tasks = new Map();
  return {
    timers: {
      now: () => now,
      random: () => 0.5,
      setTimeout(fn, ms) {
        const id = nextId++;
        tasks.set(id, { id, fn, at: now + Math.max(0, ms), delay: ms });
        return id;
      },
      clearTimeout(handle) {
        tasks.delete(handle);
      },
    },
    pendingCount: () => tasks.size,
    pendingDelays: () => [...tasks.values()].map((t) => t.delay),
    advance(ms) {
      now += ms;
      while (true) {
        const ready = [...tasks.values()]
          .filter((t) => t.at <= now)
          .sort((a, b) => a.at - b.at || a.id - b.id);
        if (ready.length === 0) break;
        const first = ready[0];
        tasks.delete(first.id);
        first.fn();
      }
    },
  };
}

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
      const sock = { socketId, url, closed: false, queue: [], waiter: null };
      sockets.set(socketId, sock);
      connects.push({ socketId, url });
      return { socketId, protocol: null };
    },
    async send(socketId, data, binary) {
      const sock = getSocket(socketId);
      if (sock.closed) throw new Error('socket closed');
      sentFrames.push({ socketId, binary, data, parsed: binary ? null : JSON.parse(data) });
    },
    async recv(socketId) {
      const sock = getSocket(socketId);
      if (sock.queue.length > 0) return sock.queue.shift();
      if (sock.closed) return { kind: 'closed', code: 1000, reason: 'closed' };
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

  const pushText = (socketId, frameObj) => {
    const sock = getSocket(socketId);
    const msg = { kind: 'text', data: JSON.stringify(frameObj) };
    if (sock.waiter) {
      const w = sock.waiter;
      sock.waiter = null;
      w(msg);
    } else {
      sock.queue.push(msg);
    }
  };

  return { client, connects, sentFrames, closes, pushText };
}

async function waitFor(predicate, timeoutMs = 2_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((r) => setTimeout(r, 5));
  }
  throw new Error('waitFor timed out');
}

function makeAccount(id = 'acc-1', overrides = {}) {
  return {
    id,
    revision: 1,
    generation: 1,
    installationId: ['bot'],
    providerPackage: 'maka.channel.dingtalk',
    channelKind: 'dingtalk',
    enabled: true,
    config: {
      clientId: syntheticClientId,
      chatScope: 'p2p_and_group_mentions',
    },
    credentialConfigured: true,
    status: 'stopped',
    updatedAt: 100,
    ...overrides,
  };
}

test('Stream Mode lifecycle: open, ping opaque ACK, callback ACK, inbound, webhook reply, and proactive OpenAPI push', async () => {
  const wsHub = createMockWsHub();
  const statuses = [];
  const inbound = [];
  const outboxQueue = [];
  const acks = [];
  const httpCalls = [];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeDingTalkCredential(syntheticSecret),
        generation: 1,
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail: detail ?? null });
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      inbound.push(input);
      return { outcome: 'accepted', sequence: inbound.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      const items = outboxQueue.splice(0, outboxQueue.length);
      return { kind: 'ready', items, feedback: [] };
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
      httpCalls.push(req);
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            endpoint: 'wss://wss-open-connection.dingtalk.com:443/connect',
            ticket: syntheticTicket,
          }),
        };
      }
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ accessToken: syntheticToken, expireIn: 7200 }),
        };
      }
      if (req.url.startsWith('https://oapi.dingtalk.com/robot/sendBySession')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ errcode: 0 }) };
      }
      if (req.url.endsWith('/v1.0/robot/oToMessages/batchSend')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ processQueryKey: 'q1' }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(runtime, http, wsHub.client, {
    reconcileIntervalMs: 60_000,
    outboxIdlePollMs: 50,
    pingWatchdogMs: 30_000,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => statuses.some((s) => s.status === 'connected'));
    assert.equal(wsHub.connects.length, 1);
    assert.ok(wsHub.connects[0].url.includes(`ticket=${encodeURIComponent(syntheticTicket)}`));

    wsHub.pushText(1, {
      type: 'SYSTEM',
      headers: { topic: 'ping', messageId: 'ping-1' },
      data: '{"opaque":"abc-123"}',
    });
    await waitFor(() => wsHub.sentFrames.some((f) => f.parsed?.headers?.messageId === 'ping-1'));
    assert.deepEqual(wsHub.sentFrames[0].parsed, {
      code: 200,
      headers: { contentType: 'application/json', messageId: 'ping-1' },
      message: 'OK',
      data: '{"opaque":"abc-123"}',
    });

    const webhookUrl = 'https://oapi.dingtalk.com/robot/sendBySession?session=valid';
    wsHub.pushText(1, {
      type: 'CALLBACK',
      headers: { topic: '/v1.0/im/bot/messages/get', messageId: 'cb-1' },
      data: JSON.stringify({
        msgId: 'msg-1',
        conversationType: '1',
        conversationId: 'cid-1',
        senderStaffId: 'staff-1',
        senderNick: 'Alice',
        robotCode: syntheticClientId,
        sessionWebhook: webhookUrl,
        sessionWebhookExpiredTime: Date.now() + 120_000,
        msgtype: 'text',
        text: { content: 'hello dingtalk' },
      }),
    });
    await waitFor(() => inbound.length === 1);
    assert.equal(inbound[0].externalMessageId, 'msg-1');
    assert.equal(inbound[0].text, 'hello dingtalk');
    const cbAck = wsHub.sentFrames.find((f) => f.parsed?.headers?.messageId === 'cb-1');
    assert.deepEqual(cbAck.parsed, {
      code: 200,
      headers: { contentType: 'application/json', messageId: 'cb-1' },
      message: 'OK',
      data: '{}',
    });

    outboxQueue.push(
      {
        id: 10,
        accountId: 'acc-1',
        generation: 1,
        inboxSequence: 1,
        bakaOutboxSequence: 1,
        chunkIndex: 0,
        conversationId: 'cid-1',
        senderId: 'staff-1',
        replyTarget: inbound[0].replyTarget,
        text: 'reply via webhook',
        attempts: 0,
        updatedAt: Date.now(),
      },
      {
        id: 11,
        accountId: 'acc-1',
        generation: 1,
        bakaOutboxSequence: 2,
        chunkIndex: 0,
        conversationId: 'cid-1',
        senderId: 'staff-1',
        replyTarget: inbound[0].replyTarget,
        text: 'proactive push via openapi',
        attempts: 0,
        updatedAt: Date.now(),
      },
    );

    await waitFor(() => acks.length === 2);
    assert.equal(acks[0].outcome, 'delivered');
    assert.equal(acks[1].outcome, 'delivered');
    assert.ok(httpCalls.some((r) => r.url === webhookUrl));
    assert.ok(httpCalls.some((r) => r.url.endsWith('/v1.0/robot/oToMessages/batchSend')));
  } finally {
    await coord.cleanup();
  }
});

test('SYSTEM disconnect reconnects cleanly and fatal auth error stops reconnecting permanently', async () => {
  const wsHub = createMockWsHub();
  let openCalls = 0;
  const statuses = [];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeDingTalkCredential(syntheticSecret),
        generation: 1,
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail: detail ?? null });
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

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        openCalls += 1;
        if (openCalls === 1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              endpoint: 'wss://wss-open-connection.dingtalk.com/connect',
              ticket: syntheticTicket,
            }),
          };
        }
        return {
          status: 401,
          ok: false,
          headers: {},
          body: JSON.stringify({
            code: 'InvalidClientIdOrSecret',
            message: `bad secret ${syntheticSecret}`,
          }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(runtime, http, wsHub.client, {
    reconcileIntervalMs: 60_000,
    backoffBaseMs: 10,
    outboxIdlePollMs: 60_000,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => wsHub.connects.length === 1);

    wsHub.pushText(1, {
      type: 'SYSTEM',
      headers: { topic: 'disconnect', messageId: 'disc-1' },
      data: '{}',
    });

    await waitFor(() => statuses.some((s) => s.status === 'error'));
    assert.equal(openCalls, 2);
    const errStatus = statuses.find((s) => s.status === 'error');
    assert.ok(!errStatus.detail.includes(syntheticSecret));

    await coord.reconcileNow();
    assert.equal(openCalls, 2);
  } finally {
    await coord.cleanup();
  }
});

test('dedup skips backpressure, pairing_required surfaces errors without blocking, and 429 backoff is isolated from inbound nudge', async () => {
  const fake = createFakeTimers();
  const wsHub = createMockWsHub();
  const pairingErrors = [];
  const submitCalls = [];
  const outboxPulls = [];
  let sendCount = 0;

  let outboxItems = [
    {
      id: 42,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: 1,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'cid-1',
      senderId: 'staff-1',
      replyTarget: {
        conversationId: 'cid-1',
        chatType: 'p2p',
        senderId: 'staff-1',
      },
      text: 'rate limited reply',
      attempts: 0,
      updatedAt: 1_000_000,
    },
  ];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeDingTalkCredential(syntheticSecret),
        generation: 1,
      };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      submitCalls.push(input.externalMessageId);
      if (
        input.externalMessageId === 'msg-bp' &&
        submitCalls.filter((x) => x === 'msg-bp').length === 1
      ) {
        return { outcome: 'backpressure' };
      }
      if (input.externalMessageId === 'msg-pair') {
        return { outcome: 'pairing_required' };
      }
      return { outcome: 'accepted', sequence: submitCalls.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      outboxPulls.push(fake.timers.now());
      const batch = outboxItems;
      outboxItems = [];
      return { kind: 'ready', items: batch, feedback: [] };
    },
    async ackOutbox() {
      return { kind: 'updated', status: 'pending', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            endpoint: 'wss://wss-open-connection.dingtalk.com/connect',
            ticket: syntheticTicket,
          }),
        };
      }
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ accessToken: syntheticToken, expireIn: 7200 }),
        };
      }
      if (req.url.endsWith('/v1.0/robot/oToMessages/batchSend')) {
        sendCount += 1;
        const body = JSON.parse(req.body);
        if (body.msgParam.includes('not paired')) {
          return {
            status: 500,
            ok: false,
            headers: {},
            body: JSON.stringify({ message: 'upstream down' }),
          };
        }
        return {
          status: 429,
          ok: false,
          headers: { 'Retry-After': '10' },
          body: JSON.stringify({ code: 'TooManyRequests', message: 'rate limit' }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(
    runtime,
    http,
    wsHub.client,
    {
      reconcileIntervalMs: 60_000,
      outboxIdlePollMs: 1_500,
      pingWatchdogMs: 90_000,
      onPairingNoticeError(accountId, detail) {
        pairingErrors.push({ accountId, detail });
      },
    },
    fake.timers,
  );

  try {
    await coord.reconcileNow();
    await waitFor(() => sendCount === 1 && fake.pendingDelays().includes(10_000));
    const pullsBeforeNudge = outboxPulls.length;

    const makeCb = (msgId, text) => ({
      type: 'CALLBACK',
      headers: { topic: '/v1.0/im/bot/messages/get', messageId: `h-${msgId}` },
      data: JSON.stringify({
        msgId,
        conversationType: '1',
        conversationId: 'cid-1',
        senderStaffId: 'staff-1',
        text: { content: text },
      }),
    });

    wsHub.pushText(1, makeCb('msg-bp', 'retry me'));
    await waitFor(() => submitCalls.length === 1);
    wsHub.pushText(1, makeCb('msg-bp', 'retry me'));
    await waitFor(() => submitCalls.length === 2);
    wsHub.pushText(1, makeCb('msg-bp', 'retry me'));

    assert.equal(outboxPulls.length, pullsBeforeNudge);
    assert.ok(fake.pendingDelays().includes(10_000));

    fake.advance(10_000);
    await waitFor(() => outboxPulls.length > pullsBeforeNudge);

    wsHub.pushText(1, makeCb('msg-pair', 'who am i'));
    await waitFor(() => pairingErrors.length === 1);
    assert.equal(pairingErrors[0].accountId, 'acc-1');
    assert.ok(pairingErrors[0].detail.includes('pairing_notice_failed'));
    assert.equal(submitCalls.filter((x) => x === 'msg-bp').length, 2);

    fake.advance(90_000);
    await waitFor(() => wsHub.closes.some((c) => c.code === 1011 && c.reason === 'ping_timeout'));
  } finally {
    await coord.cleanup();
  }
});

test('P0 shutdown contract: SleepRegistry.close rejects new timers, cleanup is idempotent with pending WS recv, and testConnection enforces cross-origin protection', async () => {
  const fake = createFakeTimers();
  const reg = new workerMod.SleepRegistry(fake.timers);
  let woke = false;
  const p = reg.sleep(5_000).then(() => {
    woke = true;
  });
  assert.equal(fake.pendingCount(), 1);
  reg.close();
  await p;
  assert.equal(woke, true);
  assert.equal(fake.pendingCount(), 0);
  await reg.sleep(5_000);
  assert.equal(fake.pendingCount(), 0);

  const wsHub = createMockWsHub();
  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        secret: protocol.serializeDingTalkCredential(syntheticSecret),
        generation: 1,
      };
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

  let fetchedHosts = [];
  const http = {
    async fetch(req) {
      fetchedHosts.push(new URL(req.url).host);
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ accessToken: syntheticToken, expireIn: 7200 }),
        };
      }
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            endpoint: 'wss://wss-open-connection.dingtalk.com/connect',
            ticket: syntheticTicket,
          }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(
    runtime,
    http,
    wsHub.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => wsHub.connects.length === 1);

  const blocked = await coord.testConnection({
    accountId: 'acc-1',
    generation: 1,
    clientId: syntheticClientId,
    apiBaseUrl: 'https://attacker.example.com',
  });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.errorCode, 'secret_required_for_override');
  assert.ok(!fetchedHosts.includes('attacker.example.com'));

  const okRes = await coord.testConnection({
    clientId: syntheticClientId,
    clientSecret: syntheticSecretAlt,
  });
  assert.equal(okRes.ok, true);
  assert.equal(okRes.streamReady, true);

  const worker = coord.getWorker('acc-1');
  assert.ok(worker);

  await coord.cleanup();
  await coord.cleanup();
  assert.equal(coord.activeWorkerCount(), 0);
  assert.equal(worker.isStopped(), true);
  await worker.start();
  assert.equal(worker.isStopped(), true);
});

test('testConnection fails when openStreamConnection returns api_error or untrusted endpoint', async () => {
  const wsHub = createMockWsHub();
  const runtime = {
    async listWorkerAccounts() {
      return [];
    },
    async readCredential() {
      return { kind: 'revoked' };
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

  let streamMode = 'disabled';
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ accessToken: syntheticToken, expireIn: 7200 }),
        };
      }
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        if (streamMode === 'disabled') {
          return {
            status: 400,
            ok: false,
            headers: {},
            body: JSON.stringify({
              code: 'StreamNotEnabled',
              message: 'Stream mode is not enabled for this app',
            }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            endpoint: 'wss://evil.example.com/steal',
            ticket: syntheticTicket,
          }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(runtime, http, wsHub.client);
  try {
    const disabledRes = await coord.testConnection({
      clientId: syntheticClientId,
      clientSecret: syntheticSecretAlt,
    });
    assert.equal(disabledRes.ok, false);
    assert.equal(disabledRes.errorCode, 'StreamNotEnabled');

    streamMode = 'hijacked';
    const ssrfRes = await coord.testConnection({
      clientId: syntheticClientId,
      clientSecret: syntheticSecretAlt,
    });
    assert.equal(ssrfRes.ok, false);
    assert.equal(ssrfRes.errorCode, 'protocol');
  } finally {
    await coord.cleanup();
  }
});

test('transient readCredential failure stops worker cleanly so next reconcileNow recovers without leaving a zombie worker', async () => {
  const wsHub = createMockWsHub();
  const statuses = [];
  let credAttempts = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      credAttempts += 1;
      if (credAttempts === 1) {
        throw new Error('transient_vault_io_timeout');
      }
      return {
        kind: 'found',
        secret: protocol.serializeDingTalkCredential(syntheticSecret),
        generation: 1,
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail: detail ?? null });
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

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/v1.0/gateway/connections/open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            endpoint: 'wss://wss-open-connection.dingtalk.com/connect',
            ticket: syntheticTicket,
          }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.DingTalkRuntimeCoordinator(runtime, http, wsHub.client, {
    reconcileIntervalMs: 60_000,
    outboxIdlePollMs: 60_000,
  });

  try {
    await coord.reconcileNow();
    const firstWorker = coord.getWorker('acc-1');
    assert.ok(firstWorker);
    await waitFor(() => firstWorker.isStopped());
    assert.equal(firstWorker.isFatalStopped(), false);
    assert.ok(
      statuses.some(
        (s) => s.status === 'error' && s.detail?.includes('transient_vault_io_timeout'),
      ),
    );

    await coord.reconcileNow();
    await waitFor(() => statuses.some((s) => s.status === 'connected'));
    assert.equal(credAttempts, 2);
    assert.notEqual(coord.getWorker('acc-1'), firstWorker);
    assert.equal(wsHub.connects.length, 1);
  } finally {
    await coord.cleanup();
  }
});
