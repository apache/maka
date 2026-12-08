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

function createHarness() {
  let nowMs = 1_700_000_000_000;
  let uuidCounter = 1;
  let timerSeq = 1;
  const activeTimers = new Map();

  const timers = {
    now: () => nowMs,
    random: () => 0.5,
    randomUuid: () => `00000000-0000-4000-8000-${String(uuidCounter++).padStart(12, '0')}`,
    setTimeout(fn, ms) {
      const id = timerSeq++;
      const entry = {
        id,
        fn,
        ms,
        handle: setTimeout(
          () => {
            activeTimers.delete(id);
            fn();
          },
          Math.min(ms, 20),
        ),
      };
      activeTimers.set(id, entry);
      return id;
    },
    clearTimeout(id) {
      const entry = activeTimers.get(id);
      if (entry) {
        clearTimeout(entry.handle);
        activeTimers.delete(id);
      }
    },
  };

  const events = {
    statusReports: [],
    inboundSubmits: [],
    outboxAcks: [],
    feedbackAcks: [],
    credentialWrites: [],
    fetches: [],
  };

  return {
    timers,
    activeTimers,
    events,
    advance(ms) {
      nowMs += ms;
    },
  };
}

function makeAccount(overrides = {}) {
  return {
    id: '11111111-1111-4111-8111-111111111111',
    revision: 1,
    generation: 1,
    installationId: ['bot'],
    providerPackage: 'maka.channel.wechat',
    channelKind: 'wechat.ilink',
    config: {},
    credentialConfigured: true,
    status: 'stopped',
    statusDetail: null,
    updatedAt: 1,
    ...overrides,
  };
}

async function waitUntil(predicate, timeoutMs = 1500) {
  const start = Date.now();
  while (!predicate()) {
    if (Date.now() - start > timeoutMs) {
      throw new Error('waitUntil timed out');
    }
    await new Promise((r) => setTimeout(r, 10));
  }
}

test('computeBackoffMs grows exponentially with bounded jitter', () => {
  assert.equal(
    workerMod.computeBackoffMs(0, () => 0.5),
    1000,
  );
  assert.equal(
    workerMod.computeBackoffMs(1, () => 0.5),
    2000,
  );
  assert.equal(
    workerMod.computeBackoffMs(2, () => 0.5),
    4000,
  );
  assert.equal(
    workerMod.computeBackoffMs(10, () => 0.5),
    30000,
  );
  assert.equal(
    workerMod.computeBackoffMs(0, () => 0),
    750,
  );
  assert.equal(
    workerMod.computeBackoffMs(0, () => 1),
    1250,
  );
});

test('QR login persists secret via channelCredentialWrite, never exposes token, and handles long-poll timeout', async () => {
  const h = createHarness();
  let pollStep = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [
        makeAccount({
          id: '11111111-1111-4111-8111-111111111111',
          generation: 2,
          credentialConfigured: false,
        }),
      ];
    },
    async readCredential() {
      return { kind: 'revoked' };
    },
    async writeCredential(id, generation, secret) {
      h.events.credentialWrites.push({ id, generation, secret });
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      h.events.statusReports.push({ id, generation, status, detail });
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'revoked' };
    },
    async pullOutbox() {
      return { kind: 'revoked' };
    },
    async ackOutbox() {
      return { kind: 'revoked' };
    },
    async ackFeedback() {
      return { kind: 'revoked' };
    },
  };

  const http = {
    async fetch(req) {
      h.events.fetches.push(req);
      if (req.url.includes('get_bot_qrcode')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            qrcode: 'secret-qr-poll-token',
            qrcode_img_content: 'https://login.weixin.qq.com/l/qr_xyz',
          }),
        };
      }
      if (req.url.includes('get_qrcode_status')) {
        pollStep += 1;
        if (pollStep === 1) throw new Error('fetch failed: operation timed out');
        if (pollStep === 2) {
          return { status: 200, ok: true, headers: {}, body: JSON.stringify({ status: 'scaned' }) };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            status: 'confirmed',
            bot_token: 'vault-only-secret-token',
            ilink_bot_id: 'bot_wx_1',
            ilink_user_id: 'user_wx_1',
            baseurl: 'https://sz.ilinkai.weixin.qq.com',
          }),
        };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, { timers: h.timers });
  const started = await coord.startQrLogin({
    accountId: '11111111-1111-4111-8111-111111111111',
    generation: 2,
  });
  assert.equal(started.qrContent, 'https://login.weixin.qq.com/l/qr_xyz');
  assert.ok(!JSON.stringify(started).includes('secret-qr-poll-token'));

  // Poll 1: long-poll timeout before expiry gracefully returns waiting.
  const p1 = await coord.pollQrLogin(started.loginId);
  assert.equal(p1.status, 'waiting');

  // Poll 2: scanned.
  const p2 = await coord.pollQrLogin(started.loginId);
  assert.equal(p2.status, 'scanned');

  // Poll 3: confirmed -> writes Vault secret, returns only non-secret metadata.
  const p3 = await coord.pollQrLogin(started.loginId);
  assert.equal(p3.status, 'confirmed');
  assert.equal(p3.botId, 'bot_wx_1');
  assert.equal(p3.baseUrl, 'https://sz.ilinkai.weixin.qq.com');
  assert.ok(!JSON.stringify(p3).includes('vault-only-secret-token'));

  assert.equal(h.events.credentialWrites.length, 1);
  assert.equal(h.events.credentialWrites[0].generation, 2);
  const stored = protocol.parseVaultCredential(h.events.credentialWrites[0].secret);
  assert.equal(stored.token, 'vault-only-secret-token');
  assert.equal(stored.baseUrl, 'https://sz.ilinkai.weixin.qq.com');

  await coord.cleanup();
  assert.equal(h.activeTimers.size, 0);
});

test('worker stops immediately on -14 session expired without retry storm', async () => {
  const h = createHarness();
  const acc = makeAccount();
  const secret = protocol.serializeVaultCredential({
    token: 'tok-expired',
    botId: 'bot_1',
    userId: 'u_1',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });
  let getUpdatesCalls = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [acc];
    },
    async readCredential() {
      return { kind: 'found', secret, generation: acc.generation };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      h.events.statusReports.push({ id, generation, status, detail });
      if (status === 'session_expired') acc.status = 'session_expired';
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
      h.events.fetches.push(req);
      if (req.url.endsWith('/getupdates')) {
        getUpdatesCalls += 1;
        assert.equal(req.timeoutMs, 35_000);
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ errcode: -14 }),
        };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    outboxIdlePollMs: 50,
  });
  await coord.reconcileNow();
  await waitUntil(() => h.events.statusReports.some((r) => r.status === 'session_expired'));

  // Reconcile again while session_expired: must NOT restart polling.
  await coord.reconcileNow();
  await new Promise((r) => setTimeout(r, 40));

  assert.equal(getUpdatesCalls, 1);
  assert.equal(coord.activeWorkerCount(), 0);
  const expiredReport = h.events.statusReports.find((r) => r.status === 'session_expired');
  assert.equal(expiredReport.detail, 'ilink_session_expired');

  await coord.cleanup();
  assert.equal(h.activeTimers.size, 0);
});

test('worker fences stale generation, chunks outbound replies, handles terminal failures, and cleans up deterministically', async () => {
  const h = createHarness();
  let currentAccount = makeAccount({ generation: 1 });
  const secret = protocol.serializeVaultCredential({
    token: 'tok-live',
    botId: 'bot_live',
    userId: 'u_live',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });

  const pendingOutbox = [
    {
      id: 101,
      accountId: currentAccount.id,
      generation: 1,
      inboxSequence: 1,
      botOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'wx_alice',
      senderId: 'wx_alice',
      replyTarget: { kind: 'wechat_ilink', userId: 'wx_alice', contextToken: 'ctx-1' },
      text: `${'A'.repeat(2500)}\n\n${'B'.repeat(2500)}`,
      attempts: 0,
      updatedAt: 1,
    },
    {
      id: 102,
      accountId: currentAccount.id,
      generation: 1,
      inboxSequence: 2,
      botOutboxSequence: 2,
      chunkIndex: 0,
      conversationId: 'wx_bad',
      senderId: 'wx_bad',
      replyTarget: {},
      text: 'missing target',
      attempts: 0,
      updatedAt: 2,
    },
  ];
  let feedbackSent = false;
  let updatesServed = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [currentAccount];
    },
    async readCredential(_id, gen) {
      if (gen !== currentAccount.generation) return { kind: 'stale_generation' };
      return { kind: 'found', secret, generation: gen };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      if (generation !== currentAccount.generation) return { kind: 'stale_generation' };
      h.events.statusReports.push({ id, generation, status, detail });
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      if (input.generation !== currentAccount.generation) return { outcome: 'stale_generation' };
      h.events.inboundSubmits.push(input);
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox(_id, gen) {
      if (gen !== currentAccount.generation) return { kind: 'stale_generation' };
      const items = pendingOutbox.splice(0, pendingOutbox.length);
      const feedback = feedbackSent
        ? []
        : ((feedbackSent = true),
          [
            {
              sequence: 7,
              conversationId: 'wx_alice',
              senderId: 'wx_alice',
              replyTarget: { kind: 'wechat_ilink', userId: 'wx_alice', contextToken: 'ctx-1' },
              stage: 'completed',
              updatedAt: 1,
            },
          ]);
      return { kind: 'ready', items, feedback };
    },
    async ackOutbox(input) {
      if (input.generation !== currentAccount.generation) return { kind: 'stale_generation' };
      h.events.outboxAcks.push(input);
      return { kind: 'updated', status: input.outcome, attempts: 1 };
    },
    async ackFeedback(id, generation, throughSequence) {
      if (generation !== currentAccount.generation) return { kind: 'stale_generation' };
      h.events.feedbackAcks.push({ id, generation, throughSequence });
      return { kind: 'applied' };
    },
  };

  const sentBodies = [];
  const http = {
    async fetch(req) {
      h.events.fetches.push(req);
      if (req.url.endsWith('/getupdates')) {
        updatesServed += 1;
        if (updatesServed === 1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              ret: 0,
              get_updates_buf: 'buf-next',
              msgs: [
                {
                  message_type: 1,
                  message_id: 'm-1',
                  from_user_id: 'wx_alice',
                  context_token: 'ctx-1',
                  item_list: [{ type: 1, text_item: { text: 'ping' } }],
                },
              ],
            }),
          };
        }
        await new Promise((r) => setTimeout(r, 15));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: 0, get_updates_buf: 'buf-next', msgs: [] }),
        };
      }
      if (req.url.endsWith('/sendmessage')) {
        sentBodies.push(JSON.parse(req.body));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0 }) };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    outboxIdlePollMs: 30,
  });
  await coord.reconcileNow();

  await waitUntil(
    () =>
      h.events.inboundSubmits.length === 1 &&
      h.events.outboxAcks.length === 2 &&
      h.events.feedbackAcks.length === 1,
  );

  // Inbound submitted with exact replyTarget & cursor propagated on subsequent poll.
  assert.equal(h.events.inboundSubmits[0].externalMessageId, 'm-1');
  assert.equal(h.events.inboundSubmits[0].text, 'ping');

  // Outbox item 101 was split into 2 chunks under 3800 chars and acked delivered.
  assert.equal(sentBodies.length, 2);
  assert.equal(sentBodies[0].msg.to_user_id, 'wx_alice');
  assert.equal(sentBodies[0].msg.context_token, 'ctx-1');
  assert.equal(
    sentBodies.map((b) => b.msg.item_list[0].text_item.text).join(''),
    `${'A'.repeat(2500)}\n\n${'B'.repeat(2500)}`,
  );
  assert.equal(h.events.outboxAcks[0].outboxId, 101);
  assert.equal(h.events.outboxAcks[0].outcome, 'delivered');

  // Outbox item 102 with invalid replyTarget was acked terminal_failure immediately (no retry loop).
  assert.equal(h.events.outboxAcks[1].outboxId, 102);
  assert.equal(h.events.outboxAcks[1].outcome, 'terminal_failure');

  // Feedback sequence acknowledged cleanly.
  assert.equal(h.events.feedbackAcks[0].throughSequence, 7);

  // Generation bump: coordinator replaces generation 1 worker cleanly with generation 2.
  currentAccount = makeAccount({ generation: 2 });
  await coord.reconcileNow();
  await waitUntil(() =>
    h.events.statusReports.some((r) => r.generation === 2 && r.status === 'connected'),
  );
  assert.equal(coord.activeWorkerCount(), 1);

  // Deterministic cleanup stops all workers and clears all timers.
  await coord.cleanup();
  assert.equal(coord.activeWorkerCount(), 0);
  assert.equal(h.activeTimers.size, 0);
});

test('P0-1: startQrLogin and pollQrLogin never leak raw qrToken or URL query on network failure', async () => {
  const h = createHarness();
  const acc = makeAccount({ generation: 3, credentialConfigured: false });
  const runtime = {
    async listWorkerAccounts() {
      return [acc];
    },
    async readCredential() {
      return { kind: 'revoked' };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'revoked' };
    },
    async pullOutbox() {
      return { kind: 'revoked' };
    },
    async ackOutbox() {
      return { kind: 'revoked' };
    },
    async ackFeedback() {
      return { kind: 'revoked' };
    },
  };

  let failStart = true;
  const http = {
    async fetch(req) {
      if (req.url.includes('get_bot_qrcode')) {
        if (failStart) {
          throw new Error(
            'error sending request for url (https://ilinkai.weixin.qq.com/ilink/bot/get_bot_qrcode?bot_type=3&secret=START_RAW_SECRET): connection reset',
          );
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            qrcode: 'SUPER_SECRET_QR_TOKEN_999',
            qrcode_img_content: 'https://login.weixin.qq.com/l/qr_ok',
          }),
        };
      }
      if (req.url.includes('get_qrcode_status')) {
        throw new Error(`error sending request for url (${req.url}): connection refused`);
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, { timers: h.timers });
  try {
    await assert.rejects(
      () => coord.startQrLogin({ accountId: acc.id, generation: 3 }),
      (err) => {
        assert.ok(!err.message.includes('START_RAW_SECRET'), `leaked secret: ${err.message}`);
        assert.equal(err.message, 'ilink_qr_start_failed');
        return true;
      },
    );

    failStart = false;
    const started = await coord.startQrLogin({ accountId: acc.id, generation: 3 });
    await assert.rejects(
      () => coord.pollQrLogin(started.loginId),
      (err) => {
        assert.ok(
          !err.message.includes('SUPER_SECRET_QR_TOKEN_999'),
          `leaked qrToken: ${err.message}`,
        );
        assert.equal(err.message, 'ilink_qr_poll_failed');
        return true;
      },
    );
  } finally {
    await coord.cleanup();
  }
});

test('P1-1: inboundLoop defers cursor advance until batch completes and backs off without advancing cursor on backpressure', async () => {
  const h = createHarness();
  const acc = makeAccount();
  const secret = protocol.serializeVaultCredential({
    token: 'tok-bp',
    botId: 'bot_bp',
    userId: 'u_bp',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });

  const requestedCursors = [];
  let backpressureRemaining = 1;
  const acceptedIds = [];

  const runtime = {
    async listWorkerAccounts() {
      return [acc];
    },
    async readCredential() {
      return { kind: 'found', secret, generation: acc.generation };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      if (input.externalMessageId === 'm-2' && backpressureRemaining > 0) {
        backpressureRemaining -= 1;
        return { outcome: 'backpressure' };
      }
      acceptedIds.push(`${input.externalMessageId}:${input.text}`);
      return { outcome: 'accepted', sequence: acceptedIds.length, feedbackStage: 'accepted' };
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
      if (req.url.endsWith('/getupdates')) {
        const body = JSON.parse(req.body);
        requestedCursors.push(body.get_updates_buf);
        if (body.get_updates_buf === '') {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              ret: 0,
              get_updates_buf: 'cursor-after-batch',
              msgs: [
                {
                  message_type: 1,
                  message_id: 'm-1',
                  from_user_id: 'wx_u',
                  context_token: 'ctx-1',
                  item_list: [{ type: 2, image_item: {} }],
                },
                {
                  message_type: 1,
                  message_id: 'm-2',
                  from_user_id: 'wx_u',
                  context_token: 'ctx-1',
                  item_list: [{ type: 1, text_item: { text: 'second' } }],
                },
              ],
            }),
          };
        }
        await new Promise((r) => setTimeout(r, 15));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: 0, get_updates_buf: body.get_updates_buf, msgs: [] }),
        };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    backoffBaseMs: 5,
    backoffMaxMs: 10,
    outboxIdlePollMs: 50,
  });
  try {
    await coord.reconcileNow();
    await waitUntil(() => requestedCursors.includes('cursor-after-batch'));
    // First two getupdates MUST both use old cursor '' because batch 1 hit backpressure on m-2.
    assert.equal(requestedCursors[0], '');
    assert.equal(requestedCursors[1], '');
    assert.equal(requestedCursors[2], 'cursor-after-batch');
    assert.ok(acceptedIds.includes('m-1:[attachment]'));
    assert.ok(acceptedIds.includes('m-2:second'));
  } finally {
    await coord.cleanup();
  }
});

test('P1-2: multi-chunk outbox retries resume from failed chunk with deterministic client_id and never resend chunk 0', async () => {
  const h = createHarness();
  const acc = makeAccount();
  const secret = protocol.serializeVaultCredential({
    token: 'tok-chunk',
    botId: 'bot_chunk',
    userId: 'u_chunk',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });

  const multiChunkItem = {
    id: 505,
    accountId: acc.id,
    generation: 1,
    inboxSequence: 1,
    botOutboxSequence: 1,
    chunkIndex: 0,
    conversationId: 'wx_alice',
    senderId: 'wx_alice',
    replyTarget: { kind: 'wechat_ilink', userId: 'wx_alice', contextToken: 'ctx-505' },
    text: `${'A'.repeat(3000)}\n\n${'B'.repeat(3000)}\n\n${'C'.repeat(3000)}`,
    attempts: 0,
    updatedAt: 1,
  };
  let delivered = false;
  let chunk1FailedOnce = false;
  const sentClientIds = [];

  const runtime = {
    async listWorkerAccounts() {
      return [acc];
    },
    async readCredential() {
      return { kind: 'found', secret, generation: acc.generation };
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
      return { kind: 'ready', items: delivered ? [] : [multiChunkItem], feedback: [] };
    },
    async ackOutbox(input) {
      h.events.outboxAcks.push(input);
      if (input.outcome === 'delivered') delivered = true;
      return { kind: 'updated', status: input.outcome, attempts: h.events.outboxAcks.length };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/getupdates')) {
        await new Promise((r) => setTimeout(r, 20));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0, msgs: [] }) };
      }
      if (req.url.endsWith('/sendmessage')) {
        const body = JSON.parse(req.body);
        const cid = body.msg.client_id;
        sentClientIds.push(cid);
        if (cid === 'maka-505-1' && !chunk1FailedOnce) {
          chunk1FailedOnce = true;
          return { status: 503, ok: false, headers: {}, body: 'service unavailable' };
        }
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0 }) };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    outboxIdlePollMs: 10,
  });
  try {
    await coord.reconcileNow();
    await waitUntil(() => delivered);

    // Chunk 0 sent ONCE, chunk 1 failed once then retried with same deterministic client_id, chunk 2 sent once.
    assert.deepEqual(sentClientIds, ['maka-505-0', 'maka-505-1', 'maka-505-1', 'maka-505-2']);
    assert.equal(h.events.outboxAcks[0].outcome, 'retryable_failure');
    assert.equal(h.events.outboxAcks[1].outcome, 'delivered');
  } finally {
    await coord.cleanup();
  }
});

test('P1-4 & P2-3: active QR suppresses old worker, reconcilePending coalesces concurrent wakeups, concurrent startQrLogin enforces cap, and inactive accounts are rejected pre-fetch', async () => {
  const h = createHarness();
  const reloginAcc = makeAccount({
    id: '22222222-2222-4222-8222-222222222222',
    generation: 2,
    credentialConfigured: true,
  });
  const activeAccounts = [reloginAcc];
  for (let i = 0; i < 10; i += 1) {
    activeAccounts.push(
      makeAccount({
        id: `33333333-3333-4333-8333-${String(i + 1).padStart(12, '0')}`,
        generation: 1,
        credentialConfigured: false,
      }),
    );
  }
  const oldSecret = protocol.serializeVaultCredential({
    token: 'old-expired-token',
    botId: 'bot_old',
    userId: 'u_old',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });
  let currentSecret = oldSecret;
  let getUpdatesCount = 0;
  let listCalls = 0;
  let releaseFirstList = null;

  const runtime = {
    async listWorkerAccounts() {
      listCalls += 1;
      if (releaseFirstList) {
        const wait = releaseFirstList;
        releaseFirstList = null;
        await wait;
      }
      return [...activeAccounts];
    },
    async readCredential(id) {
      if (id === reloginAcc.id) {
        return { kind: 'found', secret: currentSecret, generation: reloginAcc.generation };
      }
      return { kind: 'found', secret: null, generation: 1 };
    },
    async writeCredential(_id, _gen, secret) {
      currentSecret = secret;
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      h.events.statusReports.push({ id, generation, status, detail });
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

  let qrSeq = 0;
  const http = {
    async fetch(req) {
      h.events.fetches.push(req);
      if (req.url.includes('get_bot_qrcode')) {
        await new Promise((r) => setTimeout(r, 5));
        const n = ++qrSeq;
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            qrcode: `qr-tok-${n}`,
            qrcode_img_content: `https://login.weixin.qq.com/l/qr_${n}`,
          }),
        };
      }
      if (req.url.includes('get_qrcode_status')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            status: 'confirmed',
            bot_token: 'fresh-token-after-relogin',
            ilink_bot_id: 'bot_fresh',
            ilink_user_id: 'u_fresh',
            baseurl: 'https://ilinkai.weixin.qq.com',
          }),
        };
      }
      if (req.url.endsWith('/getupdates')) {
        getUpdatesCount += 1;
        if (req.headers.Authorization === 'Bearer old-expired-token') {
          return { status: 200, ok: true, headers: {}, body: JSON.stringify({ errcode: -14 }) };
        }
        await new Promise((r) => setTimeout(r, 15));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0, msgs: [] }) };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    outboxIdlePollMs: 50,
  });
  try {
    // P2-3: inactive account / mismatched generation rejected BEFORE any external HTTP fetch.
    await assert.rejects(
      () =>
        coord.startQrLogin({
          accountId: '99999999-9999-4999-8999-999999999999',
          generation: 1,
        }),
      (err) => err.kind === 'invalid_target',
    );
    await assert.rejects(
      () => coord.startQrLogin({ accountId: reloginAcc.id, generation: 999 }),
      (err) => err.kind === 'invalid_target',
    );
    assert.equal(h.events.fetches.length, 0);

    // P1-4a: Start QR login for reloginAcc -> reconcileNow MUST NOT launch worker with old credentials.
    const started = await coord.startQrLogin({ accountId: reloginAcc.id, generation: 2 });
    await coord.reconcileNow();
    await new Promise((r) => setTimeout(r, 25));
    assert.equal(getUpdatesCount, 0);
    assert.ok(!h.events.statusReports.some((r) => r.status === 'session_expired'));

    // Confirm QR -> credential updated, QR session cleared, worker starts immediately with fresh token.
    const confirmed = await coord.pollQrLogin(started.loginId);
    assert.equal(confirmed.status, 'confirmed');
    await waitUntil(() =>
      h.events.statusReports.some((r) => r.id === reloginAcc.id && r.status === 'connected'),
    );
    assert.ok(!h.events.statusReports.some((r) => r.status === 'session_expired'));

    // P1-4b: reconcilePending coalesces concurrent reconcileNow() call while in-flight.
    const listBefore = listCalls;
    let unblock;
    releaseFirstList = new Promise((resolve) => {
      unblock = resolve;
    });
    const firstPass = coord.reconcileNow();
    const secondPass = coord.reconcileNow();
    unblock();
    await Promise.all([firstPass, secondPass]);
    assert.equal(listCalls - listBefore, 2, 'coalesced follow-up reconcile pass must execute');

    // P1-4c: Concurrent startQrLogin enforces MAX_ACTIVE_QR_SESSIONS cap and same-account replacement.
    const concurrentStarts = [];
    for (let i = 1; i <= 10; i += 1) {
      concurrentStarts.push(
        coord.startQrLogin({
          accountId: activeAccounts[i].id,
          generation: 1,
        }),
      );
    }
    // Also race a duplicate start for account 1.
    concurrentStarts.push(
      coord.startQrLogin({
        accountId: activeAccounts[1].id,
        generation: 1,
      }),
    );
    await Promise.all(concurrentStarts);
    assert.ok(
      coord.activeQrSessionCount() <= workerMod.MAX_ACTIVE_QR_SESSIONS,
      `expected <= ${workerMod.MAX_ACTIVE_QR_SESSIONS}, got ${coord.activeQrSessionCount()}`,
    );
  } finally {
    await coord.cleanup();
  }
});

test('P1-5: host service binds request context.invoke for QR RPCs and stopped worker never writes after stop()', async () => {
  const hostMod = await loadPluginModule('host.ts');
  const acc = makeAccount({ generation: 1, credentialConfigured: false });

  const activationFetches = [];
  const requestFetches = [];

  const activationHost = {
    async invoke(req) {
      if (req.operation === 'fetch') {
        activationFetches.push(req);
        throw new Error('activation host must not be used for QR RPC fetches');
      }
      if (req.operation === 'call' && req.method === 'channelWorkerAccounts') {
        return { accounts: [acc] };
      }
      if (req.operation === 'call' && req.method === 'channelCredentialRead') {
        return { kind: 'found', secret: null, generation: 1 };
      }
      if (req.operation === 'mutate') {
        return {
          receipt: {
            kind: 'recorded',
            outcome: { kind: 'returned', result: { kind: 'success', value: { kind: 'applied' } } },
          },
        };
      }
      throw new Error(`unexpected host op: ${JSON.stringify(req)}`);
    },
  };

  const requestContext = {
    async invoke(req) {
      if (req.operation === 'fetch') {
        requestFetches.push(req);
        if (req.url.includes('get_bot_qrcode')) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              ret: 0,
              qrcode: 'req-ctx-qr-tok',
              qrcode_img_content: 'https://login.weixin.qq.com/l/req_ctx',
            }),
          };
        }
        if (req.url.includes('get_qrcode_status')) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ status: 'wait' }),
          };
        }
      }
      throw new Error(`unexpected request ctx op: ${JSON.stringify(req)}`);
    },
  };

  await hostMod.activate({}, activationHost);
  try {
    const started = await hostMod.service.startQrLogin(
      { accountId: acc.id, generation: 1 },
      {},
      requestContext,
    );
    const polled = await hostMod.service.pollQrLogin(
      { loginId: started.loginId },
      {},
      requestContext,
    );
    assert.equal(polled.status, 'waiting');
    assert.equal(activationFetches.length, 0);
    assert.equal(requestFetches.length, 2);
  } finally {
    await hostMod.cleanup();
  }

  // Verify stopped worker does not touch runtime after in-flight fetch settles.
  const h = createHarness();
  const liveAcc = makeAccount({ generation: 1, credentialConfigured: true });
  const secret = protocol.serializeVaultCredential({
    token: 'tok-stop',
    botId: 'bot_stop',
    userId: 'u_stop',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });
  let resolveFetch;
  const writesAfterStop = [];
  let stopped = false;

  const runtime = {
    async listWorkerAccounts() {
      return [liveAcc];
    },
    async readCredential() {
      return { kind: 'found', secret, generation: 1 };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(_id, _gen, status) {
      if (stopped) writesAfterStop.push(`status:${status}`);
      return { kind: 'applied' };
    },
    async submitInbound() {
      if (stopped) writesAfterStop.push('inbound');
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (stopped) writesAfterStop.push('pullOutbox');
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      if (stopped) writesAfterStop.push('ackOutbox');
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      if (stopped) writesAfterStop.push('ackFeedback');
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/getupdates')) {
        return await new Promise((resolve) => {
          resolveFetch = resolve;
        });
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const worker = new workerMod.WechatAccountWorker(
    liveAcc,
    runtime,
    http,
    {
      longPollTimeoutMs: 35_000,
      sendMessageTimeoutMs: 15_000,
      outboxIdlePollMs: 500,
      outboxBusyPollMs: 100,
      backoffBaseMs: 10,
      backoffMaxMs: 50,
      allowLoopbackHttp: false,
    },
    h.timers,
  );
  const runPromise = worker.start();
  await waitUntil(() => typeof resolveFetch === 'function');
  stopped = true;
  worker.stop();
  resolveFetch({
    status: 200,
    ok: true,
    headers: {},
    body: JSON.stringify({ errcode: -14 }),
  });
  await runPromise;
  assert.deepEqual(writesAfterStop, []);
});

test('P2-1 & P2-3: outboxLoop only acks terminal feedback stages and handles -14 session expiry even if ackOutbox throws', async () => {
  const h = createHarness();
  const acc = makeAccount();
  const secret = protocol.serializeVaultCredential({
    token: 'tok-p2',
    botId: 'bot_p2',
    userId: 'u_p2',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  });

  let pullStep = 0;
  const runtime = {
    async listWorkerAccounts() {
      return [acc];
    },
    async readCredential() {
      return { kind: 'found', secret, generation: 1 };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      h.events.statusReports.push({ id, generation, status, detail });
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      pullStep += 1;
      if (pullStep === 1) {
        // Only non-terminal feedback: must NOT call ackFeedback!
        return {
          kind: 'ready',
          items: [],
          feedback: [
            {
              sequence: 10,
              conversationId: 'c',
              senderId: 's',
              replyTarget: {},
              stage: 'accepted',
              updatedAt: 1,
            },
            {
              sequence: 11,
              conversationId: 'c',
              senderId: 's',
              replyTarget: {},
              stage: 'typing',
              updatedAt: 2,
            },
          ],
        };
      }
      if (pullStep === 2) {
        // Mixed terminal + non-terminal: must ack ONLY through max terminal sequence (12), not 13!
        return {
          kind: 'ready',
          items: [
            {
              id: 777,
              accountId: acc.id,
              generation: 1,
              inboxSequence: 12,
              botOutboxSequence: 1,
              chunkIndex: 0,
              conversationId: 'wx_alice',
              senderId: 'wx_alice',
              replyTarget: { kind: 'wechat_ilink', userId: 'wx_alice', contextToken: 'ctx-777' },
              text: 'will hit -14',
              attempts: 0,
              updatedAt: 3,
            },
          ],
          feedback: [
            {
              sequence: 12,
              conversationId: 'c',
              senderId: 's',
              replyTarget: {},
              stage: 'failed',
              updatedAt: 3,
            },
            {
              sequence: 13,
              conversationId: 'c',
              senderId: 's',
              replyTarget: {},
              stage: 'typing',
              updatedAt: 4,
            },
          ],
        };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox() {
      throw new Error('simulated sqlite busy during -14 ackOutbox');
    },
    async ackFeedback(id, generation, throughSequence) {
      h.events.feedbackAcks.push({ id, generation, throughSequence });
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/getupdates')) {
        await new Promise((r) => setTimeout(r, 25));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0, msgs: [] }) };
      }
      if (req.url.endsWith('/sendmessage')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ errcode: -14 }) };
      }
      throw new Error(`Unexpected URL: ${req.url}`);
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(runtime, http, {
    timers: h.timers,
    outboxIdlePollMs: 10,
  });
  try {
    await coord.reconcileNow();
    await waitUntil(() => h.events.statusReports.some((r) => r.status === 'session_expired'));

    assert.equal(h.events.feedbackAcks.length, 1);
    assert.equal(h.events.feedbackAcks[0].throughSequence, 12);
    assert.equal(coord.activeWorkerCount(), 0);
  } finally {
    await coord.cleanup();
  }
});
