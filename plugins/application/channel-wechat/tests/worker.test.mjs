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
      return [];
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
              stage: 'typing',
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
