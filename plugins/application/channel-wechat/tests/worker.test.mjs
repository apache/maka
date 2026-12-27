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
const protocolMod = await loadPluginModule('protocol.ts');

function createHarness() {
  const accounts = new Map();
  const secrets = new Map();
  const statuses = [];
  const inbounds = [];
  const outboxAcks = [];
  const feedbackAcks = [];
  let outboxQueue = [];
  let feedbackQueue = [];

  const runtime = {
    async listWorkerAccounts() {
      return [...accounts.values()].map((acc) => ({
        ...acc,
        credentialConfigured: secrets.has(acc.id),
      }));
    },
    async readCredential(id, generation) {
      const acc = accounts.get(id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== generation) return { kind: 'stale_generation' };
      return { kind: 'found', secret: secrets.get(id) ?? null, generation };
    },
    async writeCredential(id, generation, secret) {
      const acc = accounts.get(id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== generation) return { kind: 'stale_generation' };
      secrets.set(id, secret);
      return { kind: 'applied' };
    },
    async reportStatus(id, generation, status, detail) {
      const acc = accounts.get(id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== generation) return { kind: 'stale_generation' };
      acc.status = status;
      acc.statusDetail = detail ?? null;
      statuses.push({ id, generation, status, detail: detail ?? null });
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      const acc = accounts.get(input.id);
      if (!acc) return { outcome: 'revoked' };
      if (acc.generation !== input.generation) return { outcome: 'stale_generation' };
      inbounds.push(input);
      return { outcome: 'accepted', sequence: inbounds.length, feedbackStage: 'accepted' };
    },
    async pullOutbox(id, generation) {
      const acc = accounts.get(id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== generation) return { kind: 'stale_generation' };
      const items = outboxQueue.filter((item) => item.accountId === id);
      const feedback = feedbackQueue.splice(0, feedbackQueue.length);
      return { kind: 'ready', items, feedback };
    },
    async ackOutbox(input) {
      const acc = accounts.get(input.id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== input.generation) return { kind: 'stale_generation' };
      outboxAcks.push(input);
      if (input.outcome === 'delivered' || input.outcome === 'terminal_failure') {
        outboxQueue = outboxQueue.filter((item) => item.id !== input.outboxId);
        return {
          kind: 'updated',
          status: input.outcome === 'delivered' ? 'delivered' : 'failed_terminal',
          attempts: 1,
        };
      }
      const existing = outboxQueue.find((item) => item.id === input.outboxId);
      if (!existing) return { kind: 'not_found' };
      existing.attempts += 1;
      if (existing.attempts >= 8) {
        outboxQueue = outboxQueue.filter((item) => item.id !== input.outboxId);
        return { kind: 'updated', status: 'failed_terminal', attempts: existing.attempts };
      }
      return { kind: 'updated', status: 'pending', attempts: existing.attempts };
    },
    async ackFeedback(id, generation, throughSequence) {
      const acc = accounts.get(id);
      if (!acc) return { kind: 'revoked' };
      if (acc.generation !== generation) return { kind: 'stale_generation' };
      feedbackAcks.push({ id, generation, throughSequence });
      return { kind: 'applied' };
    },
  };

  return {
    accounts,
    secrets,
    statuses,
    inbounds,
    outboxAcks,
    feedbackAcks,
    setOutbox(items) {
      outboxQueue = items;
    },
    setFeedback(items) {
      feedbackQueue = items;
    },
    runtime,
  };
}

function makeAccount(id, generation = 1, status = 'stopped') {
  return {
    id,
    revision: 1,
    generation,
    installationId: ['bot'],
    providerPackage: 'maka.channel.wechat',
    channelKind: 'wechat.ilink',
    config: {},
    credentialConfigured: false,
    status,
    statusDetail: null,
    updatedAt: 1,
  };
}

async function waitFor(predicate, timeoutMs = 2_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error('timed out waiting for condition');
}

test('computeBackoffMs grows exponentially with bounded jitter', () => {
  const lo = workerMod.computeBackoffMs(0, () => 0);
  const hi = workerMod.computeBackoffMs(0, () => 1);
  assert.equal(lo, 750);
  assert.equal(hi, 1250);

  const capped = workerMod.computeBackoffMs(20, () => 0.5);
  assert.equal(capped, 30_000);
});

test('QR login persists secret only to Vault, redacts failure diagnostics, and replays confirmed receipt once', async () => {
  const h = createHarness();
  const accId = '11111111-1111-4111-8111-111111111111';
  h.accounts.set(accId, makeAccount(accId, 1, 'awaiting_login'));

  let pollStep = 0;
  const http = {
    async fetch(req) {
      if (req.url.includes('get_bot_qrcode')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            qrcode: 'secret-qr-tok-999',
            qrcode_img_content: 'https://login.weixin.qq.com/l/qr999',
          }),
        };
      }
      if (req.url.includes('get_qrcode_status')) {
        pollStep += 1;
        if (pollStep === 1) {
          throw new Error(`request failed for ${req.url} token=LEAK_ME`);
        }
        if (pollStep === 2) {
          throw new Error('request timed out');
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            status: 'confirmed',
            bot_token: 'vault-secret-token-777',
            ilink_bot_id: 'bot-777',
            ilink_user_id: 'owner-777',
            baseurl: 'https://ilinkai.weixin.qq.com',
          }),
        };
      }
      await new Promise((r) => setTimeout(r, 30));
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ret: 0, get_updates_buf: 'c1', msgs: [] }),
      };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 5_000,
  });

  try {
    const started = await coord.startQrLogin({ accountId: accId, generation: 1 });
    assert.equal(started.qrContent, 'https://login.weixin.qq.com/l/qr999');
    assert.ok(!JSON.stringify(started).includes('secret-qr-tok-999'));

    // Network failure redacts raw URL query and secret tokens.
    await assert.rejects(
      () => coord.pollQrLogin(started.loginId),
      (err) => !err.message.includes('secret-qr-tok-999') && !err.message.includes('LEAK_ME'),
    );

    // Timeout before expiry returns waiting.
    const waiting = await coord.pollQrLogin(started.loginId);
    assert.equal(waiting.status, 'waiting');

    // Confirmation persists secret in Vault, never returns bot_token, and populates accountProfiles.
    const confirmed = await coord.pollQrLogin(started.loginId);
    assert.equal(confirmed.status, 'confirmed');
    assert.equal(confirmed.botId, 'bot-777');
    assert.ok(!JSON.stringify(confirmed).includes('vault-secret-token-777'));
    assert.deepEqual(coord.accountProfiles(), {
      profiles: [{ accountId: accId, botId: 'bot-777' }],
    });

    const parsed = protocolMod.parseVaultCredential(h.secrets.get(accId));
    assert.equal(parsed?.token, 'vault-secret-token-777');

    // A remounted UI polling the already-confirmed loginId receives the one-shot confirmed receipt.
    const replayed = await coord.pollQrLogin(started.loginId);
    assert.equal(replayed.status, 'confirmed');
    assert.equal(replayed.botId, 'bot-777');
    assert.equal((await coord.pollQrLogin(started.loginId)).status, 'not_found');
  } finally {
    await coord.cleanup();
  }
});

test('worker stops immediately on -14 session expired without retry storm', async () => {
  const h = createHarness();
  const accId = '22222222-2222-4222-8222-222222222222';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'expired-tok',
      botId: 'bot-2',
      userId: 'u-2',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let getUpdatesCalls = 0;
  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        getUpdatesCalls += 1;
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ errcode: -14, errmsg: 'session expired' }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 50,
    backoffBaseMs: 20,
    backoffMaxMs: 50,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => h.accounts.get(accId).status === 'session_expired');
    await new Promise((r) => setTimeout(r, 120));
    assert.equal(getUpdatesCalls, 1);
    assert.equal(coord.activeWorkerCount(), 0);
  } finally {
    await coord.cleanup();
  }
});

test('inboundLoop skips poison-pill entries while advancing cursor and preserves cursor on backpressure', async () => {
  const h = createHarness();
  const accId = '33333333-3333-4333-8333-333333333333';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-cursor',
      botId: 'bot-3',
      userId: 'u-3',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let backpressureOnce = true;
  const baseSubmit = h.runtime.submitInbound;
  h.runtime.submitInbound = async (input) => {
    if (input.externalMessageId === 'bp-msg' && backpressureOnce) {
      backpressureOnce = false;
      return { outcome: 'backpressure' };
    }
    return await baseSubmit(input);
  };

  const seenCursors = [];
  const http = {
    async fetch(req) {
      if (!req.url.includes('getupdates')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0 }) };
      }
      const parsed = JSON.parse(req.body);
      seenCursors.push(parsed.get_updates_buf);
      if (parsed.get_updates_buf === '') {
        // Batch 1 contains a poison-pill entry AND a valid sibling; cursor MUST advance to cur-1.
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            get_updates_buf: 'cur-1',
            msgs: [
              {
                message_type: 1,
                message_id: 'bad-missing-ctx',
                from_user_id: 'wx1',
                item_list: [{ type: 1, text_item: { text: 'bad' } }],
              },
              {
                message_type: 1,
                message_id: 'good-1',
                from_user_id: 'wx1',
                context_token: 'ctx1',
                item_list: [{ type: 1, text_item: { text: 'ok' } }],
              },
            ],
          }),
        };
      }
      if (parsed.get_updates_buf === 'cur-1') {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ret: 0,
            get_updates_buf: 'cur-2',
            msgs: [
              {
                message_type: 1,
                message_id: 'bp-msg',
                from_user_id: 'wx1',
                context_token: 'ctx2',
                item_list: [{ type: 1, text_item: { text: 'retry me' } }],
              },
            ],
          }),
        };
      }
      await new Promise((r) => setTimeout(r, 30));
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ret: 0, get_updates_buf: 'cur-2', msgs: [] }),
      };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 5_000,
    backoffBaseMs: 10,
    backoffMaxMs: 20,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => seenCursors.includes('cur-2'));

    // cur-1 appeared twice because backpressure preserved cur-1 for retry, then advanced to cur-2.
    assert.equal(seenCursors[0], '');
    assert.equal(seenCursors[1], 'cur-1');
    assert.equal(seenCursors[2], 'cur-1');
    assert.equal(seenCursors[3], 'cur-2');
    assert.deepEqual(
      h.inbounds.map((m) => m.externalMessageId),
      ['good-1', 'bp-msg'],
    );
  } finally {
    await coord.cleanup();
  }
});

test('multi-chunk outbox resumes from failed chunk and clears progress on failed_terminal ack', async () => {
  const h = createHarness();
  const accId = '44444444-4444-4444-8444-444444444444';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-outbox',
      botId: 'bot-4',
      userId: 'u-4',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  // Two chunks: chunk 0 succeeds, chunk 1 fails retryably once, then succeeds on retry.
  const twoChunkText = `${'a'.repeat(3700)}\n\n${'b'.repeat(400)}`;
  const terminalText = `${'x'.repeat(3700)}\n\n${'y'.repeat(400)}`;
  h.setOutbox([
    {
      id: 101,
      accountId: accId,
      generation: 1,
      inboxSequence: 1,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'wx-u4',
      senderId: 'wx-u4',
      replyTarget: { kind: 'wechat_ilink', userId: 'wx-u4', contextToken: 'ctx-4' },
      text: twoChunkText,
      attempts: 0,
      updatedAt: 1,
    },
    {
      id: 102,
      accountId: accId,
      generation: 1,
      inboxSequence: 2,
      bakaOutboxSequence: 2,
      chunkIndex: 0,
      conversationId: 'wx-u4',
      senderId: 'wx-u4',
      replyTarget: { kind: 'wechat_ilink', userId: 'wx-u4', contextToken: 'ctx-4' },
      text: terminalText,
      attempts: 7, // Next retryable failure reaches MAX_OUTBOX_ATTEMPTS -> failed_terminal
      updatedAt: 2,
    },
  ]);

  const sentClientIds = [];
  let fail101Chunk1Once = true;
  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        await new Promise((r) => setTimeout(r, 80));
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0, msgs: [] }) };
      }
      if (req.url.includes('sendmessage')) {
        const body = JSON.parse(req.body);
        const cid = body.msg.client_id;
        sentClientIds.push(cid);
        if (cid === 'maka-101-1' && fail101Chunk1Once) {
          fail101Chunk1Once = false;
          return { status: 503, ok: false, headers: {}, body: 'temporary outage' };
        }
        if (cid === 'maka-102-1') {
          return { status: 503, ok: false, headers: {}, body: 'exhaust retries' };
        }
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0 }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 25,
    outboxBusyPollMs: 15,
    backoffBaseMs: 10,
    backoffMaxMs: 20,
  });

  try {
    await coord.reconcileNow();
    await waitFor(
      () =>
        h.outboxAcks.some((a) => a.outboxId === 101 && a.outcome === 'delivered') &&
        h.outboxAcks.some((a) => a.outboxId === 102 && a.outcome === 'retryable_failure'),
    );

    // Chunk 0 of item 101 must only be sent once; retry resumed directly at chunk 1.
    assert.equal(sentClientIds.filter((id) => id === 'maka-101-0').length, 1);
    assert.equal(sentClientIds.filter((id) => id === 'maka-101-1').length, 2);
  } finally {
    await coord.cleanup();
  }
});

test('worker fences stale generation, acks only terminal feedback stages, and cleans up deterministically', async () => {
  const h = createHarness();
  const accId = '55555555-5555-4555-8555-555555555555';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-fence',
      botId: 'bot-5',
      userId: 'u-5',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );
  h.setFeedback([
    {
      sequence: 1,
      conversationId: 'wx',
      senderId: 'wx',
      replyTarget: {},
      stage: 'accepted',
      updatedAt: 1,
    },
    {
      sequence: 2,
      conversationId: 'wx',
      senderId: 'wx',
      replyTarget: {},
      stage: 'completed',
      updatedAt: 2,
    },
    {
      sequence: 3,
      conversationId: 'wx',
      senderId: 'wx',
      replyTarget: {},
      stage: 'typing',
      updatedAt: 3,
    },
  ]);

  const http = {
    async fetch() {
      await new Promise((r) => setTimeout(r, 40));
      return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0, msgs: [] }) };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 25,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => h.feedbackAcks.length === 1);
    assert.equal(
      h.feedbackAcks[0].throughSequence,
      2,
      'non-terminal typing stage 3 must not be acked',
    );

    // Generation bump fences old worker on reconcile.
    h.accounts.get(accId).generation = 2;
    await coord.reconcileNow();
    assert.equal(coord.activeWorkerCount(), 1);
  } finally {
    await coord.cleanup();
    assert.equal(coord.activeWorkerCount(), 0);
  }
});

test('inboundLoop delivers messages with 64-bit integer message_id values without precision loss', async () => {
  const h = createHarness();
  const accId = '66666666-6666-4666-8666-666666666666';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-64bit',
      botId: 'bot-6',
      userId: 'u-6',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let sentBatch = false;
  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        if (!sentBatch) {
          sentBatch = true;
          return {
            status: 200,
            ok: true,
            headers: {},
            body:
              '{"ret":0,"get_updates_buf":"cur-64bit","msgs":[' +
              '{"message_type":1,"message_id":7441535359615655688,"from_user_id":"wx_alice@im.wechat","context_token":"ctx-a","item_list":[{"type":1,"text_item":{"text":"first"}}]},' +
              '{"message_type":1,"message_id":7441535359615655689,"from_user_id":"wx_alice@im.wechat","context_token":"ctx-b","item_list":[{"type":1,"text_item":{"text":"second"}}]}' +
              ']}',
          };
        }
        await new Promise((r) => setTimeout(r, 40));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: '{"ret":0,"get_updates_buf":"cur-64bit","msgs":[]}',
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{"ret":0}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 5_000,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => h.inbounds.length === 2);
    assert.deepEqual(
      h.inbounds.map((m) => ({ id: m.externalMessageId, text: m.text })),
      [
        { id: '7441535359615655688', text: 'first' },
        { id: '7441535359615655689', text: 'second' },
      ],
    );
  } finally {
    await coord.cleanup();
  }
});

test('sendmessage ret=-2 fails terminally without retrying, surfaces statusDetail across empty polls, and clears on new inbound message', async () => {
  const h = createHarness();
  const accId = '77777777-7777-4777-8777-777777777777';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-ctx-expired',
      botId: 'bot-7',
      userId: 'u-7',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let sendCalls = 0;
  let emptyPollsAfterFailure = 0;
  let deliverInboundNow = false;
  let sentInbound = false;

  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        if (deliverInboundNow && !sentInbound) {
          sentInbound = true;
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              ret: 0,
              get_updates_buf: 'cur-fresh',
              msgs: [
                {
                  message_type: 1,
                  message_id: 'fresh-1',
                  from_user_id: 'wx-u7',
                  context_token: 'ctx-fresh',
                  item_list: [{ type: 1, text_item: { text: 'wake up' } }],
                },
              ],
            }),
          };
        }
        if (sendCalls > 0) {
          emptyPollsAfterFailure += 1;
        }
        await new Promise((r) => setTimeout(r, 15));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: 0, get_updates_buf: 'cur-1', msgs: [] }),
        };
      }
      if (req.url.includes('sendmessage')) {
        sendCalls += 1;
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: -2 }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 20,
    outboxBusyPollMs: 10,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => h.accounts.get(accId).status === 'connected');

    h.setOutbox([
      {
        id: 201,
        accountId: accId,
        generation: 1,
        bakaOutboxSequence: 1,
        chunkIndex: 0,
        conversationId: 'wx-u7',
        senderId: 'wx-u7',
        replyTarget: { kind: 'wechat_ilink', userId: 'wx-u7', contextToken: 'ctx-expired' },
        text: 'scheduled summary',
        attempts: 0,
        updatedAt: 1,
      },
    ]);

    await waitFor(
      () =>
        h.outboxAcks.length === 1 && h.accounts.get(accId).statusDetail === 'ilink_context_expired',
    );
    assert.equal(sendCalls, 1, 'ret=-2 must not retry sendmessage');
    assert.equal(h.outboxAcks[0].outcome, 'terminal_failure');
    assert.equal(h.outboxAcks[0].error, 'ilink_context_expired');
    assert.equal(h.accounts.get(accId).status, 'connected');
    assert.equal(coord.activeWorkerCount(), 1, 'worker must stay alive for inbound messages');

    // Subsequent empty getupdates polls must not wipe the context-expired warning.
    await waitFor(() => emptyPollsAfterFailure >= 3);
    assert.equal(h.accounts.get(accId).status, 'connected');
    assert.equal(h.accounts.get(accId).statusDetail, 'ilink_context_expired');

    // Once a new accepted inbound message arrives, statusDetail clears automatically.
    deliverInboundNow = true;
    await waitFor(() => h.inbounds.length === 1 && h.accounts.get(accId).statusDetail === null);
    assert.equal(h.accounts.get(accId).status, 'connected');
  } finally {
    await coord.cleanup();
  }
});

test('persisted ilink_context_expired statusDetail survives worker restart and clears on successful outbound delivery', async () => {
  const h = createHarness();
  const accId = '88888888-8888-4888-8888-888888888888';
  const account = makeAccount(accId, 1, 'connected');
  account.statusDetail = 'ilink_context_expired';
  h.accounts.set(accId, account);
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-ctx-recover',
      botId: 'bot-8',
      userId: 'u-8',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let emptyPolls = 0;
  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        emptyPolls += 1;
        await new Promise((r) => setTimeout(r, 15));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: 0, get_updates_buf: 'cur-8', msgs: [] }),
        };
      }
      if (req.url.includes('sendmessage')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ret: 0 }) };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 20,
    outboxBusyPollMs: 10,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => emptyPolls >= 2 && h.accounts.get(accId).status === 'connected');
    assert.equal(h.accounts.get(accId).statusDetail, 'ilink_context_expired');

    h.setOutbox([
      {
        id: 301,
        accountId: accId,
        generation: 1,
        bakaOutboxSequence: 1,
        chunkIndex: 0,
        conversationId: 'wx-u8',
        senderId: 'wx-u8',
        replyTarget: { kind: 'wechat_ilink', userId: 'wx-u8', contextToken: 'ctx-valid' },
        text: 'recovered reply',
        attempts: 0,
        updatedAt: 1,
      },
    ]);

    await waitFor(
      () =>
        h.outboxAcks.some((a) => a.outboxId === 301 && a.outcome === 'delivered') &&
        h.accounts.get(accId).statusDetail === null,
    );
    assert.equal(h.accounts.get(accId).status, 'connected');
  } finally {
    await coord.cleanup();
  }
});

test('in-flight and pre-queued stale-token ret=-2 failures do not re-arm ilink_context_expired after a fresh inbound message', async () => {
  const h = createHarness();
  const accId = '99999999-9999-4999-8999-999999999999';
  h.accounts.set(accId, makeAccount(accId, 1, 'stopped'));
  h.secrets.set(
    accId,
    protocolMod.serializeVaultCredential({
      token: 'tok-ctx-race',
      botId: 'bot-9',
      userId: 'u-9',
      baseUrl: 'https://ilinkai.weixin.qq.com',
    }),
  );

  let releaseInFlightSend;
  const inFlightSendStarted = new Promise((resolve) => {
    releaseInFlightSend = resolve;
  });
  let finishInFlightSend;
  const inFlightSendGate = new Promise((resolve) => {
    finishInFlightSend = resolve;
  });

  let sendInboundNow = false;
  let inboundDelivered = false;
  const http = {
    async fetch(req) {
      if (req.url.includes('getupdates')) {
        if (sendInboundNow && !inboundDelivered) {
          inboundDelivered = true;
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              ret: 0,
              get_updates_buf: 'cur-fresh-9',
              msgs: [
                {
                  message_type: 1,
                  message_id: 'fresh-9',
                  from_user_id: 'wx-u9',
                  context_token: 'ctx-fresh',
                  item_list: [{ type: 1, text_item: { text: 'hello again' } }],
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
          body: JSON.stringify({ ret: 0, get_updates_buf: 'cur-9', msgs: [] }),
        };
      }
      if (req.url.includes('sendmessage')) {
        const body = JSON.parse(req.body);
        if (body.msg.client_id === 'maka-401-0') {
          releaseInFlightSend();
          await inFlightSendGate;
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ret: -2 }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: '{}' };
    },
  };

  const coord = new workerMod.WechatRuntimeCoordinator(h.runtime, http, {
    reconcileIntervalMs: 5_000,
    outboxIdlePollMs: 20,
    outboxBusyPollMs: 10,
  });

  try {
    await coord.reconcileNow();
    await waitFor(() => h.accounts.get(accId).status === 'connected');

    // Queue an in-flight item (401) and a pre-queued stale-token item (402), both using ctx-old.
    h.setOutbox([
      {
        id: 401,
        accountId: accId,
        generation: 1,
        bakaOutboxSequence: 1,
        chunkIndex: 0,
        conversationId: 'wx-u9',
        senderId: 'wx-u9',
        replyTarget: { kind: 'wechat_ilink', userId: 'wx-u9', contextToken: 'ctx-old' },
        text: 'in-flight stale push',
        attempts: 0,
        updatedAt: 1,
      },
      {
        id: 402,
        accountId: accId,
        generation: 1,
        bakaOutboxSequence: 2,
        chunkIndex: 0,
        conversationId: 'wx-u9',
        senderId: 'wx-u9',
        replyTarget: { kind: 'wechat_ilink', userId: 'wx-u9', contextToken: 'ctx-old' },
        text: 'pre-queued stale push',
        attempts: 0,
        updatedAt: 2,
      },
    ]);

    await inFlightSendStarted;
    // Fresh inbound message arrives while 401 is still in flight and 402 is still pending.
    sendInboundNow = true;
    await waitFor(() => h.inbounds.length === 1);

    // Let 401 finish with ret=-2, then 402 sends with ctx-old and also hits ret=-2.
    finishInFlightSend();
    await waitFor(() => h.outboxAcks.length === 2);
    assert.deepEqual(
      h.outboxAcks.map((a) => ({ id: a.outboxId, outcome: a.outcome, error: a.error })),
      [
        { id: 401, outcome: 'terminal_failure', error: 'ilink_context_expired' },
        { id: 402, outcome: 'terminal_failure', error: 'ilink_context_expired' },
      ],
    );
    assert.equal(h.accounts.get(accId).status, 'connected');
    assert.equal(
      h.accounts.get(accId).statusDetail,
      null,
      'stale-token ret=-2 must not re-arm ilink_context_expired after fresh inbound',
    );

    // A ret=-2 against the current fresh token must still surface ilink_context_expired.
    h.setOutbox([
      {
        id: 403,
        accountId: accId,
        generation: 1,
        bakaOutboxSequence: 3,
        chunkIndex: 0,
        conversationId: 'wx-u9',
        senderId: 'wx-u9',
        replyTarget: { kind: 'wechat_ilink', userId: 'wx-u9', contextToken: 'ctx-fresh' },
        text: 'fresh token quota hit',
        attempts: 0,
        updatedAt: 3,
      },
    ]);
    await waitFor(
      () =>
        h.outboxAcks.length === 3 && h.accounts.get(accId).statusDetail === 'ilink_context_expired',
    );
    assert.equal(h.outboxAcks[2].outcome, 'terminal_failure');
    assert.equal(h.outboxAcks[2].error, 'ilink_context_expired');
  } finally {
    await coord.cleanup();
  }
});
