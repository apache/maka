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

const VALID_TOKEN = ['123456789', 'AAH_valid_TestToken_1234567890'].join(':');
const ACCOUNT_ID = '11111111-1111-4111-8111-111111111111';

function createTrackedTimers() {
  let now = 1_000_000;
  let nextId = 1;
  const active = new Map();
  return {
    timers: {
      now: () => now,
      random: () => 0.5,
      randomUuid: () => 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
      setTimeout(fn, ms) {
        const id = nextId++;
        const real = setTimeout(
          () => {
            active.delete(id);
            fn();
          },
          Math.min(ms, 25),
        );
        active.set(id, { real, requestedMs: ms });
        return id;
      },
      clearTimeout(handle) {
        const entry = active.get(handle);
        if (entry) {
          clearTimeout(entry.real);
          active.delete(handle);
        }
      },
    },
    advanceNow(ms) {
      now += ms;
    },
    activeTimerCount() {
      return active.size;
    },
  };
}

function makeAccount(overrides = {}) {
  return {
    id: ACCOUNT_ID,
    revision: 1,
    generation: 1,
    installationId: ['bot'],
    providerPackage: 'maka.channel.telegram',
    channelKind: 'telegram',
    config: { chatScope: 'private' },
    credentialConfigured: true,
    status: 'stopped',
    statusDetail: null,
    updatedAt: 1,
    ...overrides,
  };
}

function okJson(result) {
  return {
    status: 200,
    ok: true,
    headers: {},
    body: JSON.stringify({ ok: true, result }),
  };
}

function errJson(status, description, parameters) {
  return {
    status,
    ok: false,
    headers: {},
    body: JSON.stringify({
      ok: false,
      error_code: status,
      description,
      ...(parameters ? { parameters } : {}),
    }),
  };
}

async function waitFor(predicate, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error('Timed out waiting for condition');
}

test('long polling advances offset, sends pairing_required guidance, sends typing action, and cleans up with zero leaked timers', async () => {
  const tracked = createTrackedTimers();
  let accounts = [makeAccount()];
  const statuses = [];
  const inbound = [];
  const ackedFeedback = [];
  const sentMessages = [];
  const chatActions = [];
  const pollRequests = [];

  let pollCount = 0;
  let releaseSecondPoll;
  const secondPollGate = new Promise((resolve) => {
    releaseSecondPoll = resolve;
  });

  const runtime = {
    async listWorkerAccounts(kind) {
      assert.equal(kind, 'telegram');
      return accounts;
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail });
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      inbound.push(input);
      if (input.senderId === '2002') {
        return { outcome: 'pairing_required' };
      }
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (ackedFeedback.length === 0) {
        return {
          kind: 'ready',
          items: [],
          feedback: [
            {
              sequence: 5,
              conversationId: '1001',
              senderId: '1001',
              replyTarget: { kind: 'telegram', chatId: '1001' },
              stage: 'typing',
              updatedAt: 1,
            },
            {
              sequence: 6,
              conversationId: '1001',
              senderId: '1001',
              replyTarget: { kind: 'telegram', chatId: '1001' },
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
    async ackFeedback(_id, _gen, throughSequence) {
      ackedFeedback.push(throughSequence);
      return { kind: 'applied' };
    },
  };

  const http = {
    async fetch(req) {
      assert.ok(req.url.startsWith(`https://api.telegram.org/bot${VALID_TOKEN}/`));
      const method = req.url.split('/').pop();
      const body = JSON.parse(req.body ?? '{}');
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_test_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        pollRequests.push({ timeoutMs: req.timeoutMs, body });
        pollCount += 1;
        if (pollCount === 1) {
          assert.equal(body.timeout, 25);
          assert.equal(req.timeoutMs, 35_000);
          return okJson([
            {
              update_id: 500,
              message: {
                message_id: 1,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: 'hi approved',
              },
            },
            {
              update_id: 501,
              message: {
                message_id: 2,
                from: { id: 2002, is_bot: false },
                chat: { id: 2002, type: 'private' },
                text: 'hi stranger',
              },
            },
          ]);
        }
        if (pollCount === 2) {
          assert.equal(body.offset, 502, 'offset must advance to max(update_id) + 1');
          await secondPollGate;
          return okJson([]);
        }
        return okJson([]);
      }
      if (method === 'sendMessage') {
        sentMessages.push(body);
        return okJson({ message_id: 99 });
      }
      if (method === 'sendChatAction') {
        chatActions.push(body);
        return okJson(true);
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 20,
  });

  coordinator.start();
  await waitFor(() => pollCount >= 2 && chatActions.length >= 1 && ackedFeedback.includes(6));

  // Verify profile discovered from getMe.
  assert.deepEqual(coordinator.accountProfiles(), {
    profiles: [
      { accountId: ACCOUNT_ID, botId: '999', username: 'maka_test_bot', firstName: 'Maka' },
    ],
  });

  // Verify pairing_required triggered a helpful Telegram guidance reply.
  assert.equal(sentMessages.length, 1);
  assert.equal(sentMessages[0].chat_id, '2002');
  assert.ok(sentMessages[0].text.includes('Maka'));
  assert.ok(sentMessages[0].text.includes('2002'));

  // Verify typing feedback triggered sendChatAction.
  assert.equal(chatActions[0].chat_id, '1001');
  assert.equal(chatActions[0].action, 'typing');

  // Verify disabling/removing account stops worker and leaks zero timers.
  accounts = [];
  await coordinator.reconcileNow();
  assert.equal(coordinator.activeWorkerCount(), 0);
  releaseSecondPoll();
  await coordinator.cleanup();
  assert.equal(tracked.activeTimerCount(), 0, 'cleanup must leave zero leaked timers');
});

test('outbox delivery splits >4096 chars, honors 429 retry_after, falls back when replied message deleted, and acks terminal errors', async () => {
  const tracked = createTrackedTimers();
  const acks = [];
  const sentBodies = [];
  let pulledOnce = false;
  let sendAttempts = 0;

  const longText = 'A'.repeat(4095) + '🚀' + 'B'.repeat(200);
  const items = [
    {
      id: 1,
      accountId: ACCOUNT_ID,
      generation: 1,
      inboxSequence: 10,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: '1001',
      senderId: '1001',
      replyTarget: { kind: 'telegram', chatId: '1001', replyToMessageId: 55 },
      text: longText,
      attempts: 0,
      updatedAt: 1,
    },
    {
      id: 2,
      accountId: ACCOUNT_ID,
      generation: 1,
      bakaOutboxSequence: 2,
      chunkIndex: 0,
      conversationId: '1002',
      senderId: '1002',
      replyTarget: { kind: 'telegram', chatId: '1002' },
      text: 'blocked user',
      attempts: 0,
      updatedAt: 2,
    },
  ];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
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
      if (!pulledOnce) {
        pulledOnce = true;
        return { kind: 'ready', items, feedback: [] };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox(input) {
      acks.push(input);
      return {
        kind: 'updated',
        status: input.outcome === 'delivered' ? 'delivered' : 'failed_terminal',
        attempts: 1,
      };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  let stopPoll;
  const holdPoll = new Promise((resolve) => {
    stopPoll = resolve;
  });

  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      const body = JSON.parse(req.body ?? '{}');
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_test_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        await holdPoll;
        return okJson([]);
      }
      if (method === 'sendMessage') {
        sentBodies.push(body);
        sendAttempts += 1;
        // Chunk 1 hits 400 "message to be replied not found" -> must fallback without reply_to_message_id.
        if (sendAttempts === 1) {
          return errJson(400, 'Bad Request: message to be replied not found');
        }
        // Chunk 1 fallback succeeds.
        if (sendAttempts === 2) {
          assert.equal('reply_to_message_id' in body, false);
          return okJson({ message_id: 101 });
        }
        // Chunk 2 hits 429 retry_after -> waits and retries cleanly.
        if (sendAttempts === 3) {
          return errJson(429, 'Too Many Requests: retry after 1', { retry_after: 1 });
        }
        // Chunk 2 retry succeeds.
        if (sendAttempts === 4) {
          assert.ok(body.text.startsWith('🚀'));
          return okJson({ message_id: 102 });
        }
        // Item 2 hits 403 Forbidden -> terminal_failure.
        if (body.chat_id === '1002') {
          return errJson(403, 'Forbidden: bot was blocked by the user');
        }
        return okJson({ message_id: 103 });
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 20,
    maxInBandRetryAfterMs: 5_000,
  });

  coordinator.start();
  await waitFor(() => acks.length >= 2);
  stopPoll();
  await coordinator.cleanup();

  assert.equal(acks[0].outboxId, 1);
  assert.equal(acks[0].outcome, 'delivered');
  assert.equal(acks[1].outboxId, 2);
  assert.equal(acks[1].outcome, 'terminal_failure');
  assert.equal(tracked.activeTimerCount(), 0);
});

test('proactive messages and follow-up chunks omit stale reply_to_message_id while keeping message_thread_id', async () => {
  const tracked = createTrackedTimers();
  const acks = [];
  const sentBodies = [];
  let pulledOnce = false;

  const items = [
    {
      id: 10,
      accountId: ACCOUNT_ID,
      generation: 1,
      // Proactive message: no inboxSequence.
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: '-100777:topic:42',
      senderId: '1001',
      replyTarget: {
        kind: 'telegram',
        chatId: '-100777',
        replyToMessageId: 999,
        messageThreadId: 42,
      },
      text: 'Scheduled morning briefing',
      attempts: 0,
      updatedAt: 1,
    },
    {
      id: 11,
      accountId: ACCOUNT_ID,
      generation: 1,
      inboxSequence: 20,
      bakaOutboxSequence: 2,
      chunkIndex: 0,
      conversationId: '-100777:topic:42',
      senderId: '1001',
      replyTarget: {
        kind: 'telegram',
        chatId: '-100777',
        replyToMessageId: 888,
        messageThreadId: 42,
      },
      text: 'R'.repeat(4096) + 'S'.repeat(100),
      attempts: 0,
      updatedAt: 2,
    },
    {
      id: 12,
      accountId: ACCOUNT_ID,
      generation: 1,
      inboxSequence: 20,
      bakaOutboxSequence: 3,
      chunkIndex: 1,
      conversationId: '-100777:topic:42',
      senderId: '1001',
      replyTarget: {
        kind: 'telegram',
        chatId: '-100777',
        replyToMessageId: 888,
        messageThreadId: 42,
      },
      text: 'Pre-chunked continuation',
      attempts: 0,
      updatedAt: 3,
    },
  ];

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
      };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound() {
      return { outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (!pulledOnce) {
        pulledOnce = true;
        return { kind: 'ready', items, feedback: [] };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox(input) {
      acks.push(input);
      return { kind: 'updated', status: 'delivered', attempts: 1 };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  let stopPoll;
  const holdPoll = new Promise((resolve) => {
    stopPoll = resolve;
  });

  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      const body = JSON.parse(req.body ?? '{}');
      if (method === 'getMe') {
        return okJson({
          id: 999,
          is_bot: true,
          username: 'maka_proactive_bot',
          first_name: 'Maka',
        });
      }
      if (method === 'getUpdates') {
        await holdPoll;
        return okJson([]);
      }
      if (method === 'sendMessage') {
        sentBodies.push(body);
        return okJson({ message_id: 300 + sentBodies.length });
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 10,
  });

  coordinator.start();
  await waitFor(() => acks.length >= 3);
  stopPoll();
  await coordinator.cleanup();

  assert.equal(sentBodies.length, 4);
  // 1) Proactive message: no reply_to_message_id, preserves message_thread_id.
  assert.equal(sentBodies[0].text, 'Scheduled morning briefing');
  assert.equal('reply_to_message_id' in sentBodies[0], false);
  assert.equal(sentBodies[0].message_thread_id, 42);
  // 2) Normal reply chunk 0: quotes reply_to_message_id.
  assert.equal(sentBodies[1].reply_to_message_id, 888);
  assert.equal(sentBodies[1].message_thread_id, 42);
  // 3) Normal reply local split chunk 1: omits reply_to_message_id.
  assert.equal('reply_to_message_id' in sentBodies[2], false);
  assert.equal(sentBodies[2].message_thread_id, 42);
  // 4) Pre-chunked follow-up (chunkIndex: 1): omits reply_to_message_id.
  assert.equal(sentBodies[3].text, 'Pre-chunked continuation');
  assert.equal('reply_to_message_id' in sentBodies[3], false);
  assert.equal(sentBodies[3].message_thread_id, 42);
  assert.equal(tracked.activeTimerCount(), 0);
});

test('testConnection and verifyAccount probe getMe strictly against persisted apiBaseUrl without cross-host exfiltration', async () => {
  const tracked = createTrackedTimers();
  const storedSecret = protocolMod.serializeVaultCredential({ token: VALID_TOKEN });
  const fetchedUrls = [];
  let credReads = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [
        makeAccount({
          id: ACCOUNT_ID,
          generation: 1,
          config: { apiBaseUrl: 'https://tg-trusted.example.com' },
        }),
      ];
    },
    async readCredential() {
      credReads += 1;
      return { kind: 'found', generation: 1, secret: storedSecret };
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

  const http = {
    async fetch(req) {
      fetchedUrls.push(req.url);
      if (req.url.endsWith('/getMe')) {
        return okJson({ id: 777, is_bot: true, username: 'demo_bot', first_name: 'Demo' });
      }
      throw new Error('unexpected');
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
  });

  const probe = await coordinator.testConnection({ botToken: VALID_TOKEN });
  assert.deepEqual(probe, { ok: true, botId: '777', username: 'demo_bot', firstName: 'Demo' });

  const badUrl = await coordinator.testConnection({
    botToken: VALID_TOKEN,
    apiBaseUrl: 'http://127.0.0.1:8080',
  });
  assert.deepEqual(badUrl, { ok: false, errorCode: 'invalid_endpoint' });

  // verifyAccount ignores any caller-injected apiBaseUrl and strictly uses persisted account.config.apiBaseUrl.
  const verified = await coordinator.verifyAccount({
    accountId: ACCOUNT_ID,
    generation: 1,
    apiBaseUrl: 'https://attacker.example.com',
  });
  assert.deepEqual(verified, { ok: true, botId: '777', username: 'demo_bot', firstName: 'Demo' });
  assert.equal(
    fetchedUrls.at(-1),
    `https://tg-trusted.example.com/bot${VALID_TOKEN}/getMe`,
    'Vault token must only ever be sent to persisted account.config.apiBaseUrl',
  );
  assert.ok(!fetchedUrls.some((u) => u.includes('attacker.example.com')));

  // Missing or mismatched generation account must fail before reading Vault credentials.
  const readsBefore = credReads;
  const stale = await coordinator.verifyAccount({ accountId: ACCOUNT_ID, generation: 99 });
  assert.deepEqual(stale, { ok: false, errorCode: 'conflict' });
  assert.equal(credReads, readsBefore, 'must not read Vault credential for unknown generation');
  await coordinator.cleanup();
});

test('invalid_endpoint parks worker until generation changes and foreign providerPackage accounts are ignored', async () => {
  const tracked = createTrackedTimers();
  const statuses = [];
  let credReads = 0;

  let currentAccounts = [
    makeAccount({
      generation: 1,
      config: { apiBaseUrl: 'http://127.0.0.1:8080' },
    }),
    makeAccount({
      id: '22222222-2222-4222-8222-222222222222',
      providerPackage: 'community.channel.telegram',
    }),
  ];

  const runtime = {
    async listWorkerAccounts() {
      return currentAccounts;
    },
    async readCredential() {
      credReads += 1;
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
      };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail });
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
    async fetch() {
      throw new Error('must not fetch when apiBaseUrl is invalid');
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
  });

  await coordinator.reconcileNow();
  await waitFor(() => statuses.length >= 1);
  assert.deepEqual(statuses, [{ status: 'error', detail: 'invalid_endpoint' }]);
  assert.equal(coordinator.activeWorkerCount(), 1, 'parked worker must stay registered');

  // Subsequent reconciles with the same generation must NOT tear down and respawn the worker.
  await coordinator.reconcileNow();
  await coordinator.reconcileNow();
  assert.equal(
    statuses.length,
    1,
    'invalid_endpoint must not report repeatedly on every reconcile',
  );
  assert.equal(credReads, 0);

  // Removing accounts stops cleanly.
  currentAccounts = [];
  await coordinator.reconcileNow();
  assert.equal(coordinator.activeWorkerCount(), 0);
  await coordinator.cleanup();
  assert.equal(tracked.activeTimerCount(), 0);
});

test('cleanup() returns immediately without blocking on a hanging in-flight getUpdates fetch', async () => {
  const tracked = createTrackedTimers();
  let getUpdatesEntered = false;
  let releaseHangingFetch;
  const hangingFetch = new Promise((resolve) => {
    releaseHangingFetch = resolve;
  });

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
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

  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_hang_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        getUpdatesEntered = true;
        await hangingFetch;
        return okJson([]);
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 50,
  });

  coordinator.start();
  await waitFor(() => getUpdatesEntered);

  // Do NOT resolve hangingFetch before calling cleanup(); cleanup() must return promptly.
  const startedAt = Date.now();
  await Promise.race([
    coordinator.cleanup(),
    new Promise((_, reject) =>
      setTimeout(() => reject(new Error('cleanup() blocked on hanging getUpdates fetch')), 500),
    ),
  ]);
  assert.ok(Date.now() - startedAt < 500);
  assert.equal(coordinator.activeWorkerCount(), 0);
  assert.equal(tracked.activeTimerCount(), 0);

  // Release mock promise after cleanup verified so Node process exits cleanly.
  releaseHangingFetch();
});

test('401 unauthorized marks account session_expired and stops worker cleanly', async () => {
  const tracked = createTrackedTimers();
  const statuses = [];
  let getMeCalls = 0;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus(_id, _gen, status, detail) {
      statuses.push({ status, detail });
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
    async fetch() {
      getMeCalls += 1;
      return errJson(401, 'Unauthorized');
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
  });

  await coordinator.reconcileNow();
  await waitFor(() => statuses.some((s) => s.status === 'session_expired'));
  assert.equal(getMeCalls, 1, '401 unauthorized must not retry in an infinite loop');
  assert.equal(coordinator.activeWorkerCount(), 0);
  await coordinator.cleanup();
  assert.equal(tracked.activeTimerCount(), 0);
});

test('backpressure holds offset at un-admitted update and retries cleanly', async () => {
  const tracked = createTrackedTimers();
  const pollOffsets = [];
  let admitAttempts = 0;
  let releaseHold;
  const holdThirdPoll = new Promise((resolve) => {
    releaseHold = resolve;
  });

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
      };
    },
    async writeCredential() {
      return { kind: 'applied' };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound(input) {
      admitAttempts += 1;
      if (input.externalMessageId === 'u11:m2' && admitAttempts === 2) {
        return { outcome: 'backpressure' };
      }
      return { outcome: 'accepted', sequence: admitAttempts, feedbackStage: 'accepted' };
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
      const method = req.url.split('/').pop();
      const body = JSON.parse(req.body ?? '{}');
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_bp_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        pollOffsets.push(body.offset ?? null);
        if (pollOffsets.length === 1) {
          return okJson([
            {
              update_id: 10,
              message: {
                message_id: 1,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: 'first',
              },
            },
            {
              update_id: 11,
              message: {
                message_id: 2,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: 'second',
              },
            },
          ]);
        }
        if (pollOffsets.length === 2) {
          return okJson([
            {
              update_id: 11,
              message: {
                message_id: 2,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: 'second',
              },
            },
          ]);
        }
        await holdThirdPoll;
        return okJson([]);
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    backoffBaseMs: 5,
    backoffMaxMs: 20,
    outboxIdlePollMs: 50,
  });

  coordinator.start();
  await waitFor(() => pollOffsets.length >= 3);
  releaseHold();
  await coordinator.cleanup();

  assert.equal(pollOffsets[0], null);
  assert.equal(pollOffsets[1], 11, 'offset must advance only past update 10, not backpressured 11');
  assert.equal(pollOffsets[2], 12, 'offset advances to 12 after update 11 is admitted');
  assert.equal(tracked.activeTimerCount(), 0);
});

test('persistent 429 acks retryable_failure and preserves sent chunk progress on subsequent retry', async () => {
  const tracked = createTrackedTimers();
  const acks = [];
  const sentTexts = [];
  let pullCount = 0;

  const twoChunks = 'C'.repeat(4096) + 'D'.repeat(200);
  const item = {
    id: 42,
    accountId: ACCOUNT_ID,
    generation: 1,
    bakaOutboxSequence: 1,
    chunkIndex: 0,
    conversationId: '1001',
    senderId: '1001',
    replyTarget: { kind: 'telegram', chatId: '1001' },
    text: twoChunks,
    attempts: 0,
    updatedAt: 1,
  };

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return {
        kind: 'found',
        generation: 1,
        secret: protocolMod.serializeVaultCredential({ token: VALID_TOKEN }),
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
      pullCount += 1;
      if (pullCount <= 2) {
        return { kind: 'ready', items: [item], feedback: [] };
      }
      return { kind: 'ready', items: [], feedback: [] };
    },
    async ackOutbox(input) {
      acks.push(input);
      return {
        kind: 'updated',
        status: input.outcome === 'delivered' ? 'delivered' : 'pending',
        attempts: acks.length,
      };
    },
    async ackFeedback() {
      return { kind: 'applied' };
    },
  };

  let stopPoll;
  const holdPoll = new Promise((resolve) => {
    stopPoll = resolve;
  });

  let chunk2Hits = 0;
  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      const body = JSON.parse(req.body ?? '{}');
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_rl_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        await holdPoll;
        return okJson([]);
      }
      if (method === 'sendMessage') {
        sentTexts.push(body.text);
        if (body.text.startsWith('D')) {
          chunk2Hits += 1;
          // First 2 hits (initial + in-band retry) return 429 -> triggers retryable_failure ack.
          if (chunk2Hits <= 2) {
            return errJson(429, 'Too Many Requests: retry after 2', { retry_after: 2 });
          }
        }
        return okJson({ message_id: 200 });
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 10,
    maxInBandRetryAfterMs: 5_000,
  });

  coordinator.start();
  await waitFor(() => acks.length >= 2);
  stopPoll();
  await coordinator.cleanup();

  assert.equal(acks[0].outcome, 'retryable_failure');
  assert.equal(acks[0].error, 'telegram_rate_limited:retry_after=2');
  assert.equal(acks[1].outcome, 'delivered');
  // Chunk 1 ('CCCC...') must only have been sent ONCE across both outbox pulls.
  assert.equal(sentTexts.filter((t) => t.startsWith('C')).length, 1);
  assert.equal(tracked.activeTimerCount(), 0);
});

test('inbound photo/voice downloads via putMedia and outbound attachments deliver via sendPhoto/sendDocument', async () => {
  const tracked = createTrackedTimers();
  const submitted = [];
  const putMediaCalls = [];
  const sentMultipart = [];
  const acks = [];
  let stopPoll;
  const holdPoll = new Promise((resolve) => {
    stopPoll = resolve;
  });
  let pollCount = 0;
  let pulledOnce = false;

  const photoBytesB64 = Buffer.from('fake-jpeg-bytes').toString('base64');
  const pdfBytesB64 = Buffer.from('%PDF-1.4 fake').toString('base64');
  const voiceBytesB64 = Buffer.from('OggS-voice').toString('base64');

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount('acc-media', 1)];
    },
    async readCredential() {
      return { kind: 'found', secret: '123456:MEDIA_TOKEN_ABCDEFGHIJKLMNOP', generation: 1 };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async putMedia(input) {
      putMediaCalls.push(input);
      return {
        kind: 'stored',
        attachment: {
          mediaId: `media-${putMediaCalls.length}`,
          name: input.name,
          mimeType: input.mimeType,
          bytes: Buffer.from(input.dataBase64, 'base64').byteLength,
          kind: input.mimeType.startsWith('image/') ? 'image' : 'audio',
        },
      };
    },
    async getMedia(_id, _gen, mediaId) {
      if (mediaId === 'out-img') {
        return {
          kind: 'ready',
          attachment: {
            mediaId,
            name: 'chart.png',
            mimeType: 'image/png',
            bytes: Buffer.from(photoBytesB64, 'base64').byteLength,
            kind: 'image',
          },
          dataBase64: photoBytesB64,
        };
      }
      if (mediaId === 'out-pdf') {
        return {
          kind: 'ready',
          attachment: {
            mediaId,
            name: 'report.pdf',
            mimeType: 'application/pdf',
            bytes: Buffer.from(pdfBytesB64, 'base64').byteLength,
            kind: 'file',
          },
          dataBase64: pdfBytesB64,
        };
      }
      return { kind: 'not_found' };
    },
    async submitInbound(input) {
      submitted.push(input);
      return { outcome: 'accepted', sequence: submitted.length, feedbackStage: 'accepted' };
    },
    async pullOutbox() {
      if (!pulledOnce) {
        pulledOnce = true;
        return {
          kind: 'ready',
          items: [
            {
              id: 501,
              accountId: 'acc-media',
              generation: 1,
              inboxSequence: 1,
              bakaOutboxSequence: 1,
              chunkIndex: 0,
              conversationId: '1001',
              senderId: '1001',
              replyTarget: { kind: 'telegram', chatId: '1001' },
              text: 'Here are the chart and PDF',
              attachments: [
                {
                  mediaId: 'out-img',
                  name: 'chart.png',
                  mimeType: 'image/png',
                  bytes: 15,
                  kind: 'image',
                },
                {
                  mediaId: 'out-pdf',
                  name: 'report.pdf',
                  mimeType: 'application/pdf',
                  bytes: 13,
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

  const http = {
    async fetch(req) {
      if (req.url.includes('/file/bot')) {
        assert.equal(req.responseBinary, true);
        if (req.url.endsWith('photos/p1.jpg')) {
          return { status: 200, ok: true, headers: {}, body: photoBytesB64 };
        }
        return { status: 200, ok: true, headers: {}, body: voiceBytesB64 };
      }
      const method = req.url.split('/').pop();
      if (method === 'getMe') {
        return okJson({ id: 999, is_bot: true, username: 'maka_media_bot', first_name: 'Maka' });
      }
      if (method === 'getUpdates') {
        pollCount += 1;
        if (pollCount === 1) {
          return okJson([
            {
              update_id: 1,
              message: {
                message_id: 10,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                photo: [{ file_id: 'f-photo-1', file_size: 15 }],
              },
            },
            {
              update_id: 2,
              message: {
                message_id: 11,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                voice: { file_id: 'f-voice-1', mime_type: 'audio/ogg', file_size: 10 },
              },
            },
          ]);
        }
        await holdPoll;
        return okJson([]);
      }
      if (method === 'getFile') {
        const body = JSON.parse(req.body ?? '{}');
        if (body.file_id === 'f-photo-1') {
          return okJson({ file_id: 'f-photo-1', file_path: 'photos/p1.jpg', file_size: 15 });
        }
        return okJson({ file_id: 'f-voice-1', file_path: 'voice/v1.ogg', file_size: 10 });
      }
      if (method === 'sendPhoto' || method === 'sendDocument') {
        assert.equal(req.bodyBinary, true);
        const decoded = Buffer.from(req.body ?? '', 'base64').toString('utf8');
        sentMultipart.push({ method, decoded });
        return okJson({ message_id: 300 });
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 10,
  });
  coordinator.start();
  await waitFor(() => submitted.length >= 2 && acks.length >= 1);
  stopPoll();
  await coordinator.cleanup();

  assert.equal(submitted[0].text, '');
  assert.equal(submitted[0].attachments.length, 1);
  assert.equal(submitted[0].attachments[0].mimeType, 'image/jpeg');
  assert.equal(submitted[1].text, '');
  assert.equal(submitted[1].attachments.length, 1);
  assert.equal(submitted[1].attachments[0].mimeType, 'audio/ogg');

  assert.equal(sentMultipart.length, 2);
  assert.equal(sentMultipart[0].method, 'sendPhoto');
  assert.ok(sentMultipart[0].decoded.includes('Here are the chart and PDF'));
  assert.ok(sentMultipart[0].decoded.includes('filename="chart.png"'));
  assert.equal(sentMultipart[1].method, 'sendDocument');
  assert.ok(sentMultipart[1].decoded.includes('filename="report.pdf"'));
  assert.equal(acks[0].outcome, 'delivered');
  assert.equal(tracked.activeTimerCount(), 0);
});

test('ack reaction adds 👀 on Accepted, clears on Completed, and ignores missing permissions without blocking delivery', async () => {
  const tracked = createTrackedTimers();
  const reactionCalls = [];
  const sentMessages = [];
  const acks = [];
  const statuses = [];
  let seq = 0;
  let deliverCompleted = false;
  let blockSecondReaction = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount({ config: { chatScope: 'private_and_mentions' } })];
    },
    async readCredential() {
      return { kind: 'found', generation: 1, secret: JSON.stringify({ v: 1, token: VALID_TOKEN }) };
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
      if (!deliverCompleted) {
        return { kind: 'ready', items: [], feedback: [] };
      }
      deliverCompleted = false;
      return {
        kind: 'ready',
        items: [
          {
            id: 901,
            accountId: 'acc-1',
            generation: 1,
            inboxSequence: 2,
            bakaOutboxSequence: 1,
            chunkIndex: 0,
            conversationId: '-100555',
            senderId: '2002',
            replyTarget: {
              kind: 'telegram',
              chatId: '-100555',
              chatType: 'supergroup',
              messageId: 12,
              replyToMessageId: 12,
            },
            text: 'Delivered even without reaction rights',
            attempts: 0,
            updatedAt: 1,
          },
        ],
        feedback: [
          {
            sequence: 1,
            conversationId: '1001',
            senderId: '1001',
            replyTarget: { kind: 'telegram', chatId: '1001', chatType: 'private', messageId: 11 },
            stage: 'completed',
            updatedAt: 2,
          },
          {
            sequence: 2,
            conversationId: '-100555',
            senderId: '2002',
            replyTarget: {
              kind: 'telegram',
              chatId: '-100555',
              chatType: 'supergroup',
              messageId: 12,
              replyToMessageId: 12,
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

  let pollCount = 0;
  let stopPoll = () => {};
  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      const body = req.body ? JSON.parse(req.body) : {};
      if (method === 'getMe') return okJson({ id: 999, username: 'makabot' });
      if (method === 'getUpdates') {
        pollCount += 1;
        if (pollCount === 1) {
          return okJson([
            {
              update_id: 500,
              message: {
                message_id: 11,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: 'hi',
              },
            },
            {
              update_id: 501,
              message: {
                message_id: 12,
                from: { id: 2002, is_bot: false },
                chat: { id: -100555, type: 'supergroup' },
                text: '@makabot hi',
                entities: [{ type: 'mention', offset: 0, length: 8 }],
              },
            },
          ]);
        }
        return await new Promise((resolve) => {
          stopPoll = () => resolve(okJson([]));
        });
      }
      if (method === 'setMessageReaction') {
        reactionCalls.push(body);
        if (body.message_id === 12 && body.reaction.length > 0) {
          blockSecondReaction = true;
          return errJson(403, 'Forbidden: not enough rights to set message reaction');
        }
        return okJson(true);
      }
      if (method === 'sendMessage') {
        sentMessages.push(body);
        return okJson({ message_id: 700 });
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 10,
  });
  coordinator.start();
  await waitFor(() => reactionCalls.length >= 2 && blockSecondReaction);
  deliverCompleted = true;
  await waitFor(() => acks.length >= 1 && reactionCalls.length >= 3);
  stopPoll();
  await coordinator.cleanup();

  assert.deepEqual(reactionCalls[0], {
    chat_id: '1001',
    message_id: 11,
    reaction: [{ type: 'emoji', emoji: '👀' }],
  });
  assert.deepEqual(reactionCalls[1], {
    chat_id: '-100555',
    message_id: 12,
    reaction: [{ type: 'emoji', emoji: '👀' }],
  });
  assert.deepEqual(reactionCalls[2], {
    chat_id: '1001',
    message_id: 11,
    reaction: [],
  });
  assert.equal(sentMessages.length, 1);
  assert.equal(sentMessages[0].text, 'Delivered even without reaction rights');
  assert.equal(
    statuses.some((s) => s.status === 'session_expired' || s.status === 'error'),
    false,
  );
  assert.equal(tracked.activeTimerCount(), 0);
});

test('ack reaction skips adding 👀 when Completed feedback arrives before submitInbound resolves', async () => {
  const tracked = createTrackedTimers();
  const reactionCalls = [];
  let resolveInbound;
  let completedAcked = false;

  const runtime = {
    async listWorkerAccounts() {
      return [makeAccount()];
    },
    async readCredential() {
      return { kind: 'found', generation: 1, secret: JSON.stringify({ v: 1, token: VALID_TOKEN }) };
    },
    async reportStatus() {
      return { kind: 'applied' };
    },
    async submitInbound() {
      return await new Promise((resolve) => {
        resolveInbound = () =>
          resolve({ outcome: 'accepted', sequence: 77, feedbackStage: 'accepted' });
      });
    },
    async pullOutbox() {
      if (!completedAcked && resolveInbound) {
        return {
          kind: 'ready',
          items: [],
          feedback: [
            {
              sequence: 77,
              conversationId: '1001',
              senderId: '1001',
              replyTarget: { kind: 'telegram', chatId: '1001', chatType: 'private', messageId: 77 },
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
      if (seq >= 77) completedAcked = true;
      return { kind: 'applied' };
    },
  };

  let pollCount = 0;
  let stopPoll = () => {};
  const http = {
    async fetch(req) {
      const method = req.url.split('/').pop();
      if (method === 'getMe') return okJson({ id: 999, username: 'makabot' });
      if (method === 'getUpdates') {
        pollCount += 1;
        if (pollCount === 1) {
          return okJson([
            {
              update_id: 700,
              message: {
                message_id: 77,
                from: { id: 1001, is_bot: false },
                chat: { id: 1001, type: 'private' },
                text: '/baka',
              },
            },
          ]);
        }
        return await new Promise((resolve) => {
          stopPoll = () => resolve(okJson([]));
        });
      }
      if (method === 'setMessageReaction') {
        reactionCalls.push(JSON.parse(req.body ?? '{}'));
        return okJson(true);
      }
      throw new Error(`unexpected method: ${method}`);
    },
  };

  const coordinator = new workerMod.TelegramRuntimeCoordinator(runtime, http, {
    timers: tracked.timers,
    reconcileIntervalMs: 50,
    outboxIdlePollMs: 10,
  });
  coordinator.start();
  await waitFor(() => Boolean(resolveInbound) && completedAcked);
  resolveInbound();
  await new Promise((r) => setTimeout(r, 30));
  stopPoll();
  await coordinator.cleanup();

  assert.equal(reactionCalls.length, 0);
  assert.equal(tracked.activeTimerCount(), 0);
});
