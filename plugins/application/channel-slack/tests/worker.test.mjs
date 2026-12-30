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
const proto = await loadPluginModule('protocol.ts');

const syntheticBotToken = (tag = '1') => ['synthetic', 'slack', 'bot', tag].join('-');
const syntheticAppToken = (tag = '1') => ['synthetic', 'slack', 'app', tag].join('-');

function createFakeTimers(initialNow = 10_000) {
  let nowMs = initialNow;
  let nextId = 1;
  const scheduled = new Map();
  return {
    timers: {
      now: () => nowMs,
      random: () => 0.5,
      setTimeout(cb, ms) {
        const id = nextId++;
        scheduled.set(id, { id, at: nowMs + Math.max(0, ms), ms, cb });
        return id;
      },
      clearTimeout(id) {
        scheduled.delete(id);
      },
    },
    pendingCount: () => scheduled.size,
    pendingDelays: () => [...scheduled.values()].map((entry) => entry.ms),
    async advanceBy(ms) {
      nowMs += ms;
      while (true) {
        const due = [...scheduled.values()]
          .filter((entry) => entry.at <= nowMs)
          .sort((a, b) => a.at - b.at || a.id - b.id);
        if (due.length === 0) break;
        for (const entry of due) {
          if (!scheduled.has(entry.id)) continue;
          scheduled.delete(entry.id);
          entry.cb();
        }
        await flushMicrotasks();
      }
    },
  };
}

async function flushMicrotasks(turns = 16) {
  for (let i = 0; i < turns; i += 1) {
    await Promise.resolve();
  }
}

async function waitFor(predicate, label = 'condition', maxTurns = 200) {
  for (let i = 0; i < maxTurns; i += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setImmediate(resolve));
  }
  throw new Error(`waitFor timed out: ${label}`);
}

function createMockWs() {
  let nextSocketId = 1;
  const sockets = new Map();
  const events = {
    connects: [],
    sends: [],
    closes: [],
  };

  function getSocket(socketId) {
    const s = sockets.get(socketId);
    if (!s) throw new Error(`unknown socket ${socketId}`);
    return s;
  }

  return {
    events,
    client: {
      async connect(url) {
        const socketId = nextSocketId++;
        sockets.set(socketId, {
          socketId,
          url,
          queue: [],
          waiters: [],
          closed: false,
        });
        events.connects.push({ socketId, url });
        return { socketId };
      },
      async send(socketId, data, binary) {
        events.sends.push({ socketId, data, binary });
      },
      async recv(socketId) {
        const s = getSocket(socketId);
        if (s.queue.length > 0) return s.queue.shift();
        if (s.closed) return { kind: 'closed', code: 1000, reason: 'closed' };
        return await new Promise((resolve) => {
          s.waiters.push(resolve);
        });
      },
      async close(socketId, code, reason) {
        const s = sockets.get(socketId);
        events.closes.push({ socketId, code: code ?? null, reason: reason ?? null });
        if (!s || s.closed) return;
        s.closed = true;
        while (s.waiters.length > 0) {
          const resolve = s.waiters.shift();
          resolve({ kind: 'closed', code: code ?? 1000, reason: reason ?? 'closed' });
        }
      },
    },
    pushText(socketId, obj) {
      const s = getSocket(socketId);
      const msg = { kind: 'text', data: typeof obj === 'string' ? obj : JSON.stringify(obj) };
      if (s.waiters.length > 0) {
        s.waiters.shift()(msg);
      } else {
        s.queue.push(msg);
      }
    },
    serverClose(socketId, code = 1006, reason = 'server_closed') {
      const s = getSocket(socketId);
      s.closed = true;
      const msg = { kind: 'closed', code, reason };
      while (s.waiters.length > 0) {
        s.waiters.shift()(msg);
      }
    },
  };
}

function makeWorkerAccount(overrides = {}) {
  return {
    id: 'acc-1',
    revision: 1,
    generation: 1,
    installationId: ['bot-1'],
    providerPackage: 'maka.channel.slack',
    channelKind: 'slack',
    enabled: true,
    config: {
      chatScope: 'dm_and_mentions',
      apiBaseUrl: 'https://slack.com/api',
    },
    credentialConfigured: true,
    status: 'stopped',
    statusDetail: null,
    updatedAt: 1,
    ...overrides,
  };
}

function createMockRuntime(initialAccounts, secretProvider) {
  let accounts = [...initialAccounts];
  const statuses = [];
  const inbounds = [];
  const outboxAcks = [];
  const feedbackAcks = [];
  let outboxItems = [];
  let submitHandler = async () => ({ outcome: 'accepted', sequence: 1, feedbackStage: 'accepted' });

  return {
    statuses,
    inbounds,
    outboxAcks,
    feedbackAcks,
    setAccounts(next) {
      accounts = [...next];
    },
    setOutbox(items) {
      outboxItems = [...items];
    },
    setSubmitHandler(fn) {
      submitHandler = fn;
    },
    client: {
      async listWorkerAccounts() {
        return accounts;
      },
      async readCredential(id, generation) {
        return { kind: 'found', secret: secretProvider(id, generation), generation };
      },
      async reportStatus(id, generation, status, detail) {
        statuses.push({ id, generation, status, detail: detail ?? null });
        return { kind: 'applied' };
      },
      async submitInbound(input) {
        inbounds.push(input);
        return await submitHandler(input);
      },
      async pullOutbox() {
        const items = outboxItems.splice(0, 10);
        return { kind: 'ready', items, feedback: [] };
      },
      async ackOutbox(input) {
        outboxAcks.push(input);
        return {
          kind: 'updated',
          status: input.outcome === 'delivered' ? 'delivered' : 'pending',
          attempts: 1,
        };
      },
      async ackFeedback(id, generation, throughSequence) {
        feedbackAcks.push({ id, generation, throughSequence });
        return { kind: 'applied' };
      },
    },
  };
}

test('Socket Mode sends immediate envelope ACK before slow submitInbound, deduplicates message+app_mention, and skips dedup on backpressure', async () => {
  const bot = syntheticBotToken('ack');
  const app = syntheticAppToken('ack');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let releaseSubmit = null;
  let submitCalls = 0;
  runtime.setSubmitHandler(async (input) => {
    submitCalls += 1;
    if (submitCalls === 1) {
      // Hold submitInbound open to prove WS ACK is NOT blocked on downstream work
      await new Promise((resolve) => {
        releaseSubmit = resolve;
      });
      return { outcome: 'backpressure' };
    }
    return { outcome: 'accepted', sequence: submitCalls, feedbackStage: 'accepted' };
  });

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
        };
      }
      throw new Error(`unexpected url ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'ws connect');

  ws.pushText(1, { type: 'hello', num_connections: 1 });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected');

  const payload = {
    type: 'event_callback',
    event_id: 'Ev_BP_1',
    event: {
      type: 'message',
      channel: 'C10',
      channel_type: 'channel',
      user: 'U_HUMAN',
      text: '<@U_BOT> run tests',
      ts: '1700000010.000100',
    },
  };

  ws.pushText(1, { type: 'events_api', envelope_id: 'env-1', payload });
  await waitFor(() => ws.events.sends.length === 1, 'immediate envelope ack');
  assert.deepEqual(JSON.parse(ws.events.sends[0].data), { envelope_id: 'env-1' });
  await waitFor(() => releaseSubmit !== null, 'submitInbound started');
  // Release with backpressure -> dedup MUST NOT record it
  releaseSubmit();
  await flushMicrotasks();

  // Retry same event -> admitted now because backpressure was not cached
  ws.pushText(1, { type: 'events_api', envelope_id: 'env-2', payload });
  await waitFor(() => runtime.inbounds.length === 2, 'retry admitted after backpressure');

  // Matching app_mention with same channel:ts but different event_id -> deduplicated!
  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-3',
    payload: {
      ...payload,
      event_id: 'Ev_APP_MENTION_DUP',
      event: { ...payload.event, type: 'app_mention' },
    },
  });
  await waitFor(() => ws.events.sends.length === 3, 'ack duplicate app_mention');
  await flushMicrotasks();
  assert.equal(runtime.inbounds.length, 2, 'duplicate channel:ts must not re-submit');

  await coord.cleanup();
  assert.equal(fake.pendingCount(), 0);
});

test('outboxPollSleeps and outboxBackoffSleeps are isolated: inbound accepted nudge MUST NOT interrupt HTTP 429 Retry-After', async () => {
  const bot = syntheticBotToken('429');
  const app = syntheticAppToken('429');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let postAttempts = 0;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
        };
      }
      if (req.url.endsWith('/chat.postMessage')) {
        postAttempts += 1;
        if (postAttempts === 1) {
          return {
            status: 429,
            ok: false,
            headers: { 'retry-after': '5' },
            body: JSON.stringify({ ok: false, error: 'ratelimited' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, ts: '1.1' }),
        };
      }
      throw new Error(`unexpected url ${req.url}`);
    },
  };

  runtime.setOutbox([
    {
      id: 42,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: 1,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'D1',
      senderId: 'U1',
      replyTarget: { kind: 'slack', channel: 'D1', channelType: 'im', messageTs: '100.1' },
      text: 'hello rate limit',
      attempts: 0,
      updatedAt: 1,
    },
  ]);

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { outboxIdlePollMs: 1_500, maxInBandRetryAfterMs: 10_000 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1 && postAttempts === 1, 'first 429 hit');

  ws.pushText(1, { type: 'hello' });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected');

  // Inbound accepted event triggers nudgeOutbox() while outbox is sleeping 5000ms for HTTP 429 Retry-After!
  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-nudge',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_Nudge',
      event: {
        type: 'message',
        channel: 'D1',
        channel_type: 'im',
        user: 'U1',
        text: 'ping',
        ts: '101.1',
      },
    },
  });
  await waitFor(() => runtime.inbounds.length === 1, 'inbound accepted');
  await flushMicrotasks();

  // Retry MUST NOT have fired early!
  assert.equal(postAttempts, 1, 'inbound nudge must not interrupt 429 Retry-After backoff');

  await fake.advanceBy(4_999);
  assert.equal(postAttempts, 1, '429 backoff must wait the full 5000ms');

  await fake.advanceBy(1);
  await waitFor(
    () => postAttempts === 2 && runtime.outboxAcks.length === 1,
    'retry after full 5000ms',
  );
  assert.equal(runtime.outboxAcks[0].outcome, 'delivered');

  await coord.cleanup();
  assert.equal(fake.pendingCount(), 0);
});

test('fatal auth error stops reconnect loop until generation bumps, and disconnect refresh_requested reconnects immediately', async () => {
  const bot = syntheticBotToken('auth');
  const app = syntheticAppToken('auth');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let mode = 'refresh_then_fatal';
  let openCalls = 0;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        openCalls += 1;
        if (openCalls === 1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
          };
        }
        if (mode === 'refresh_then_fatal') {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ ok: false, error: 'token_revoked' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t2' }),
        };
      }
      throw new Error(`unexpected url ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'initial ws');
  ws.pushText(1, { type: 'hello' });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected');

  // Server requests refresh -> immediate reconnect without backoff
  ws.pushText(1, { type: 'disconnect', reason: 'refresh_requested' });
  await waitFor(
    () => runtime.statuses.some((s) => s.status === 'error' && s.detail?.includes('token_revoked')),
    'fatal token_revoked reported',
  );
  assert.equal(openCalls, 2);

  // Reconciling again on the SAME generation MUST NOT spin up a reconnect loop
  await coord.reconcileNow();
  await flushMicrotasks();
  assert.equal(openCalls, 2, 'fatal auth error must not auto-restart on same generation');

  // Rotating credentials bumps generation -> cleanly starts fresh worker
  mode = 'healthy';
  runtime.setAccounts([makeWorkerAccount({ generation: 2 })]);
  await coord.reconcileNow();
  await waitFor(() => openCalls === 3 && ws.events.connects.length === 2, 'restarted on gen 2');

  await coord.cleanup();
  assert.equal(fake.pendingCount(), 0);
});

test('pairing_required dispatches asynchronously and surfaces non-silent errors (diagnostic + cooldown clear)', async () => {
  const bot = syntheticBotToken('pair');
  const app = syntheticAppToken('pair');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);
  const diagnostics = [];

  runtime.setSubmitHandler(async () => ({ outcome: 'pairing_required' }));

  let postCalls = 0;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
        };
      }
      if (req.url.endsWith('/chat.postMessage')) {
        postCalls += 1;
        if (postCalls === 1) {
          return { status: 500, ok: false, headers: {}, body: 'server_oops' };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, ts: '2.1' }),
        };
      }
      throw new Error(`unexpected url ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { onDiagnostic: (ev) => diagnostics.push(ev) },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'ws connect');
  ws.pushText(1, { type: 'hello' });

  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-p1',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_P1',
      event: {
        type: 'message',
        channel: 'D9',
        channel_type: 'im',
        user: 'U_NEW',
        text: 'hi 1',
        ts: '10.1',
      },
    },
  });
  await waitFor(() => diagnostics.length === 1, 'pairing error surfaced via diagnostic');
  assert.equal(diagnostics[0].scope, 'pairing_guidance');

  // Because failure cleared cooldown, a second unpaired message immediately retries guidance
  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-p2',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_P2',
      event: {
        type: 'message',
        channel: 'D9',
        channel_type: 'im',
        user: 'U_NEW',
        text: 'hi 2',
        ts: '10.2',
      },
    },
  });
  await waitFor(() => postCalls === 2, 'retried pairing guidance after cooldown cleared');

  await coord.cleanup();
});

test('P0 shutdown contract: SleepRegistry.close rejects new timers, worker.start after stop is no-op, cleanup never hangs on live WS', async () => {
  const fake = createFakeTimers();
  const reg = new workerMod.SleepRegistry(fake.timers);
  const p1 = reg.sleep(5_000);
  assert.equal(fake.pendingCount(), 1);
  reg.close();
  assert.equal(await p1, false);
  assert.equal(fake.pendingCount(), 0);
  // New sleep after close immediately resolves false without creating timer
  assert.equal(await reg.sleep(5_000), false);
  assert.equal(fake.pendingCount(), 0);

  const bot = syntheticBotToken('clean');
  const app = syntheticAppToken('clean');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const ws = createMockWs();
  // Make recv never resolve even on close to verify cleanup() NEVER awaits worker exit
  ws.client.recv = () => new Promise(() => {});
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  coord.start();
  await waitFor(() => ws.events.connects.length === 1, 'ws connected');
  assert.equal(coord.accountProfiles().profiles.length, 1);

  await coord.cleanup();
  await coord.cleanup(); // idempotent
  assert.equal(coord.activeWorkerCount(), 0);
  assert.equal(coord.accountProfiles().profiles.length, 0);
  assert.equal(fake.pendingCount(), 0);

  // Worker started after stop is a clean no-op
  const standalone = new workerMod.SlackAccountWorker(
    makeWorkerAccount(),
    runtime.client,
    http,
    ws.client,
    {
      allowLoopbackHttp: false,
      reconcileIntervalMs: 5_000,
      outboxIdlePollMs: 1_500,
      outboxBusyPollMs: 120,
      backoffBaseMs: 1_000,
      backoffMaxMs: 60_000,
      maxInBandRetryAfterMs: 30_000,
      helloTimeoutMs: 30_000,
      connectionWatchdogMs: 3_600_000,
      pairingNoticeCooldownMs: 300_000,
      botIdentityRetryCooldownMs: 60_000,
      httpTimeoutMs: 15_000,
      maxOutboundCodePoints: 3_900,
    },
    fake.timers,
  );
  standalone.stop();
  await standalone.start();
  assert.equal(standalone.isStopped(), true);
});

test('testConnection validates both auth.test and apps.connections.open and blocks cross-origin Vault override', async () => {
  const bot = syntheticBotToken('tc');
  const app = syntheticAppToken('tc');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  const calledUrls = [];
  const http = {
    async fetch(req) {
      calledUrls.push(req.url);
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=ok' }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );

  // Cross-origin apiBaseUrl override without re-entering tokens MUST fail before any HTTP call
  const blocked = await coord.testConnection({
    accountId: 'acc-1',
    apiBaseUrl: 'https://attacker.example.com/api',
  });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.errorCode, 'tokens_required_for_override');
  assert.equal(calledUrls.length, 0);

  // Valid Vault test invokes BOTH auth.test and apps.connections.open
  const ok = await coord.testConnection({ accountId: 'acc-1' });
  assert.equal(ok.ok, true);
  assert.equal(ok.botName, 'maka');
  assert.equal(ok.teamName, 'Acme');
  assert.deepEqual(calledUrls, [
    'https://slack.com/api/auth.test',
    'https://slack.com/api/apps.connections.open',
  ]);
  assert.equal(coord.accountProfiles().profiles.length, 1);

  await coord.cleanup();
});

test('hello_timeout closes socket with 1011 and reconnects, and disconnect link_disabled stops fatally', async () => {
  const bot = syntheticBotToken('hello');
  const app = syntheticAppToken('hello');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { helloTimeoutMs: 500, backoffBaseMs: 200, backoffMaxMs: 500 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'initial ws');

  await fake.advanceBy(500);
  await waitFor(
    () =>
      ws.events.closes.some(
        (c) => c.socketId === 1 && c.code === 1011 && c.reason === 'hello_timeout',
      ),
    'hello_timeout close',
  );

  await fake.advanceBy(1_000);
  await waitFor(() => ws.events.connects.length === 2, 'reconnected socket 2');
  ws.pushText(2, { type: 'hello' });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected socket 2');

  ws.pushText(2, { type: 'disconnect', reason: 'link_disabled' });
  await waitFor(
    () =>
      runtime.statuses.some(
        (s) => s.status === 'error' && s.detail === 'slack_socket_mode_disabled',
      ),
    'link_disabled fatal error',
  );
  await fake.advanceBy(10_000);
  assert.equal(ws.events.connects.length, 2, 'link_disabled must not reconnect');

  await coord.cleanup();
});

test('outbox chunks long messages and routes thread_ts for channel replies while omitting stale thread_ts for proactive pushes', async () => {
  const bot = syntheticBotToken('chunk');
  const app = syntheticAppToken('chunk');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  const posted = [];
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
        };
      }
      if (req.url.endsWith('/chat.postMessage')) {
        posted.push(JSON.parse(req.body));
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, ts: '9.1' }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  runtime.setOutbox([
    {
      id: 1,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: 5,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'C100',
      senderId: 'U1',
      replyTarget: { kind: 'slack', channel: 'C100', channelType: 'channel', messageTs: '100.1' },
      text: 'alpha beta gamma delta epsilon',
      attempts: 0,
      updatedAt: 1,
    },
    {
      id: 2,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: 6,
      bakaOutboxSequence: 2,
      chunkIndex: 0,
      conversationId: 'C100',
      senderId: 'U1',
      replyTarget: {
        kind: 'slack',
        channel: 'C100',
        channelType: 'channel',
        threadTs: '100.1',
        messageTs: '100.2',
      },
      text: 'thread reply',
      attempts: 0,
      updatedAt: 2,
    },
    {
      id: 3,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: null,
      bakaOutboxSequence: 3,
      chunkIndex: 0,
      conversationId: 'C100',
      senderId: 'U1',
      replyTarget: {
        kind: 'slack',
        channel: 'C100',
        channelType: 'channel',
        threadTs: '100.1',
        messageTs: '100.2',
      },
      text: 'proactive update',
      attempts: 0,
      updatedAt: 3,
    },
  ]);

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { maxOutboundCodePoints: 16 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'ws connected');
  ws.pushText(1, { type: 'hello' });
  await waitFor(() => runtime.outboxAcks.length === 3, 'all outbox items delivered');

  // Top-level channel @mention and follow-up in its thread submit with the same conversationId.
  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-ch-1',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_CH_1',
      event: {
        type: 'app_mention',
        channel: 'C100',
        user: 'U1',
        text: '<@U_BOT> first turn',
        ts: '200.1',
      },
    },
  });
  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-ch-2',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_CH_2',
      event: {
        type: 'app_mention',
        channel: 'C100',
        user: 'U1',
        text: '<@U_BOT> second turn in thread',
        thread_ts: '200.1',
        ts: '200.2',
      },
    },
  });
  await waitFor(() => runtime.inbounds.length === 2, 'both channel turns submitted');
  assert.equal(runtime.inbounds[0].conversationId, 'C100');
  assert.equal(runtime.inbounds[1].conversationId, 'C100');
  assert.equal(runtime.inbounds[1].replyTarget.threadTs, '200.1');

  const channelReplyChunks = posted.filter(
    (p) => p.text !== 'proactive update' && p.text !== 'thread reply',
  );
  assert.ok(channelReplyChunks.length >= 2, 'long message split into multiple chunks');
  assert.equal(channelReplyChunks.map((p) => p.text).join(''), 'alpha beta gamma delta epsilon');
  for (const chunk of channelReplyChunks) {
    assert.equal(chunk.thread_ts, '100.1', 'inbound channel reply threads under messageTs');
  }

  const threadReply = posted.find((p) => p.text === 'thread reply');
  assert.equal(threadReply?.thread_ts, '100.1', 'in-thread reply routes to replyTarget.threadTs');

  const proactive = posted.find((p) => p.text === 'proactive update');
  assert.ok(proactive);
  assert.equal(
    proactive.thread_ts,
    undefined,
    'proactive push must omit thread_ts even when last replyTarget had threadTs',
  );

  await coord.cleanup();
});

test('HTTP 429 Retry-After: 0 enforces at least 1000ms backoff instead of tight-looping', async () => {
  const bot = syntheticBotToken('ra0');
  const app = syntheticAppToken('ra0');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let postAttempts = 0;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
        };
      }
      if (req.url.endsWith('/chat.postMessage')) {
        postAttempts += 1;
        if (postAttempts === 1) {
          return {
            status: 429,
            ok: false,
            headers: { 'retry-after': '0' },
            body: JSON.stringify({ ok: false, error: 'ratelimited' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, ts: '1.1' }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  runtime.setOutbox([
    {
      id: 77,
      accountId: 'acc-1',
      generation: 1,
      inboxSequence: 1,
      bakaOutboxSequence: 1,
      chunkIndex: 0,
      conversationId: 'D1',
      senderId: 'U1',
      replyTarget: { kind: 'slack', channel: 'D1', channelType: 'im', messageTs: '10.1' },
      text: 'retry-after zero guard',
      attempts: 0,
      updatedAt: 1,
    },
  ]);

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { maxInBandRetryAfterMs: 10_000 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => postAttempts === 1, 'first 429 Retry-After: 0 hit');
  await flushMicrotasks();
  assert.equal(postAttempts, 1, 'Retry-After: 0 must not immediately hot-retry');

  await fake.advanceBy(999);
  assert.equal(postAttempts, 1, 'Retry-After: 0 must wait full 1000ms floor');

  await fake.advanceBy(1);
  await waitFor(
    () => postAttempts === 2 && runtime.outboxAcks.length === 1,
    'retried after 1000ms',
  );
  assert.equal(runtime.outboxAcks[0].outcome, 'delivered');

  await coord.cleanup();
});

test('hello approximate_connection_time preserves grace period at 3600s and honors 18000s without 1h clamp', async () => {
  const bot = syntheticBotToken('approx');
  const app = syntheticAppToken('approx');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { backoffBaseMs: 100, backoffMaxMs: 100 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'socket 1 connected');

  // 1) approximate_connection_time = 3600s -> must preserve full 15s grace period (3_615_000ms)
  ws.pushText(1, {
    type: 'hello',
    debug_info: { approximate_connection_time: 3_600 },
  });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected 1');

  await fake.advanceBy(3_600_000);
  assert.equal(
    ws.events.closes.some((c) => c.socketId === 1),
    false,
    'must not tear down healthy socket at 3600s before 15s grace period',
  );
  await fake.advanceBy(14_999);
  assert.equal(
    ws.events.closes.some((c) => c.socketId === 1),
    false,
    'grace period must remain active through 3614.999s',
  );
  await fake.advanceBy(1);
  await waitFor(
    () =>
      ws.events.closes.some(
        (c) => c.socketId === 1 && c.code === 1011 && c.reason === 'connection_timeout',
      ),
    'socket 1 connection_timeout after 3615s',
  );

  // 2) approximate_connection_time = 18000s (5h) -> must NOT be clamped to 1h default
  await fake.advanceBy(200);
  await waitFor(() => ws.events.connects.length === 2, 'socket 2 connected');
  ws.pushText(2, {
    type: 'hello',
    debug_info: { approximate_connection_time: 18_000 },
  });
  await flushMicrotasks();

  await fake.advanceBy(3_615_000);
  assert.equal(
    ws.events.closes.some((c) => c.socketId === 2),
    false,
    '5h session must not be killed at 1h',
  );
  await fake.advanceBy(18_000_000 - 3_615_000);
  assert.equal(
    ws.events.closes.some((c) => c.socketId === 2),
    false,
    '5h session must stay alive through 18000s before 15s grace expires',
  );
  await fake.advanceBy(15_000);
  await waitFor(
    () =>
      ws.events.closes.some(
        (c) => c.socketId === 2 && c.code === 1011 && c.reason === 'connection_timeout',
      ),
    'socket 2 connection_timeout after 18015s',
  );

  await coord.cleanup();
});

test('repeated hello_timeout escalates exponential backoff and transitions status to error on 5th failure', async () => {
  const bot = syntheticBotToken('esc');
  const app = syntheticAppToken('esc');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { helloTimeoutMs: 500, backoffBaseMs: 100, backoffMaxMs: 5_000 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'connect 1');

  // With random() === 0.5, jitter multiplier is 1.0 -> expected backoffs: 100, 200, 400, 800
  const expectedBackoffs = [100, 200, 400, 800];
  for (let i = 0; i < expectedBackoffs.length; i += 1) {
    const expected = expectedBackoffs[i];
    await fake.advanceBy(500);
    await waitFor(() => ws.events.closes.length >= i + 1, `hello_timeout ${i + 1}`);
    assert.equal(
      runtime.statuses.some((s) => s.status === 'error'),
      false,
      `must remain reconnecting before 5th failure (at failure ${i + 1})`,
    );

    await fake.advanceBy(expected - 1);
    assert.equal(ws.events.connects.length, i + 1, `backoff ${i + 1} must wait full ${expected}ms`);
    await fake.advanceBy(1);
    await waitFor(() => ws.events.connects.length === i + 2, `connect ${i + 2}`);
  }

  // 5th consecutive hello_timeout escalates status to error
  await fake.advanceBy(500);
  await waitFor(
    () => runtime.statuses.some((s) => s.status === 'error' && s.detail === 'hello_timeout'),
    'escalated to error on 5th consecutive hello_timeout',
  );

  await coord.cleanup();
});

test('transient startup auth.test failure retries on hello bypassing 60s cooldown so channel @mention is admitted', async () => {
  const bot = syntheticBotToken('id');
  const app = syntheticAppToken('id');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers(10_000);
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let authCalls = 0;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        authCalls += 1;
        if (authCalls === 1) {
          return { status: 503, ok: false, headers: {}, body: 'temporarily_unavailable' };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { botIdentityRetryCooldownMs: 60_000 },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1 && authCalls === 1, 'initial auth.test 503');

  // 5s later (well inside 60s cooldown), hello arrives -> forces auth.test refresh immediately
  await fake.advanceBy(5_000);
  ws.pushText(1, { type: 'hello' });
  await waitFor(
    () => authCalls === 2 && coord.accountProfiles().profiles.length === 1,
    'auth.test recovered on hello',
  );

  ws.pushText(1, {
    type: 'events_api',
    envelope_id: 'env-mention-after-recovery',
    payload: {
      type: 'event_callback',
      event_id: 'Ev_Recover_1',
      event: {
        type: 'message',
        channel: 'C500',
        channel_type: 'channel',
        user: 'U_HUMAN',
        text: '<@U_BOT> deploy now',
        ts: '500.1',
      },
    },
  });
  await waitFor(
    () => runtime.inbounds.length === 1,
    'channel @mention admitted after identity recovery',
  );
  assert.equal(runtime.inbounds[0].text, 'deploy now');

  await coord.cleanup();
});

test('transient readCredential failure recovers automatically on next reconcileNow', async () => {
  const bot = syntheticBotToken('cred');
  const app = syntheticAppToken('cred');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let credCalls = 0;
  runtime.client.readCredential = async (id, generation) => {
    credCalls += 1;
    if (credCalls === 1) {
      throw new Error('settings_store_unavailable');
    }
    return { kind: 'found', secret, generation };
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t1' }),
      };
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(
    () =>
      runtime.statuses.some(
        (s) => s.status === 'error' && s.detail === 'settings_store_unavailable',
      ),
    'transient credential error reported',
  );

  // Next reconcile must automatically restart the worker (not wedged as terminalStopped)
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'auto-recovered on next reconcile');
  ws.pushText(1, { type: 'hello' });
  await waitFor(
    () => runtime.statuses.some((s) => s.status === 'connected'),
    'connected after recovery',
  );

  await coord.cleanup();
});

test('successful saved-account testConnection recovers a terminalStopped worker after external Slack fix', async () => {
  const bot = syntheticBotToken('recover');
  const app = syntheticAppToken('recover');
  const secret = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  const fake = createFakeTimers();
  const ws = createMockWs();
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);

  let scopeFixed = false;
  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            ok: true,
            user_id: 'U_BOT',
            user: 'maka',
            team: 'Acme',
            team_id: 'T1',
          }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        if (!scopeFixed) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ ok: false, error: 'missing_scope' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link/?ticket=t2' }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(
    () => runtime.statuses.some((s) => s.status === 'error' && s.detail?.includes('missing_scope')),
    'fatal missing_scope reported',
  );
  assert.equal(ws.events.connects.length, 0);

  // User fixes scopes externally in Slack, then clicks Test connection in Settings
  scopeFixed = true;
  const res = await coord.testConnection({ accountId: 'acc-1' });
  assert.equal(res.ok, true);

  await waitFor(
    () => ws.events.connects.length === 1,
    'worker restarted after testConnection succeeded',
  );
  ws.pushText(1, { type: 'hello' });
  await waitFor(
    () => runtime.statuses.some((s) => s.status === 'connected'),
    'recovered to connected',
  );

  await coord.cleanup();
});

test('ack reaction adds eyes on Accepted, removes on Completed, and degrades missing_scope to diagnostic without stopping worker', async () => {
  const fake = createFakeTimers();
  const ws = createMockWs();
  const diagnostics = [];
  const reactionCalls = [];
  const posted = [];
  let seq = 0;
  let deliverFeedback = false;

  const secret = proto.serializeSlackCredentials({
    botToken: syntheticBotToken('rx'),
    appToken: syntheticAppToken('rx'),
  });
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);
  runtime.client.submitInbound = async (input) => {
    runtime.inbounds.push(input);
    seq += 1;
    return { outcome: 'accepted', sequence: seq, feedbackStage: 'accepted' };
  };
  runtime.client.pullOutbox = async () => {
    if (!deliverFeedback) return { kind: 'ready', items: [], feedback: [] };
    deliverFeedback = false;
    return {
      kind: 'ready',
      items: [
        {
          id: 801,
          accountId: 'acc-1',
          generation: 1,
          inboxSequence: 2,
          bakaOutboxSequence: 1,
          chunkIndex: 0,
          conversationId: 'D200',
          senderId: 'U200',
          replyTarget: {
            kind: 'slack',
            channel: 'D200',
            channelType: 'im',
            messageTs: '1700.0002',
          },
          text: 'Still delivered without reactions:write',
          attempts: 0,
          updatedAt: 2,
        },
      ],
      feedback: [
        {
          sequence: 1,
          conversationId: 'D100',
          senderId: 'U100',
          replyTarget: {
            kind: 'slack',
            channel: 'D100',
            channelType: 'im',
            messageTs: '1700.0001',
          },
          stage: 'completed',
          updatedAt: 2,
        },
        {
          sequence: 2,
          conversationId: 'D200',
          senderId: 'U200',
          replyTarget: {
            kind: 'slack',
            channel: 'D200',
            channelType: 'im',
            messageTs: '1700.0002',
          },
          stage: 'completed',
          updatedAt: 3,
        },
      ],
    };
  };

  const http = {
    async fetch(req) {
      const body = req.body ? JSON.parse(req.body) : {};
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, user_id: 'U_BOT', user: 'maka' }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link?ticket=1' }),
        };
      }
      if (req.url.endsWith('/reactions.add')) {
        reactionCalls.push({ method: 'add', body });
        if (body.timestamp === '1700.0002') {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ ok: false, error: 'missing_scope' }),
          };
        }
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ok: true }) };
      }
      if (req.url.endsWith('/reactions.remove')) {
        reactionCalls.push({ method: 'remove', body });
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ok: true }) };
      }
      if (req.url.endsWith('/chat.postMessage')) {
        posted.push(body);
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, ts: '1700.9999' }),
        };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    { onDiagnostic: (e) => diagnostics.push(e) },
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'ws connected');
  ws.pushText(1, { type: 'hello' });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected');

  ws.pushText(1, {
    envelope_id: 'env-1',
    type: 'events_api',
    payload: {
      type: 'event_callback',
      event_id: 'Ev1',
      event: {
        type: 'message',
        channel: 'D100',
        channel_type: 'im',
        user: 'U100',
        text: 'hi',
        ts: '1700.0001',
      },
    },
  });
  ws.pushText(1, {
    envelope_id: 'env-2',
    type: 'events_api',
    payload: {
      type: 'event_callback',
      event_id: 'Ev2',
      event: {
        type: 'message',
        channel: 'D200',
        channel_type: 'im',
        user: 'U200',
        text: 'hi 2',
        ts: '1700.0002',
      },
    },
  });
  await waitFor(() => reactionCalls.length >= 2 && diagnostics.length >= 1, 'reactions attempted');

  deliverFeedback = true;
  await fake.advanceBy(2_000);
  await waitFor(() => posted.length >= 1 && reactionCalls.length >= 3, 'completed and removed');

  assert.equal(reactionCalls[0].method, 'add');
  assert.deepEqual(reactionCalls[0].body, {
    channel: 'D100',
    timestamp: '1700.0001',
    name: 'eyes',
  });
  assert.equal(reactionCalls[1].method, 'add');
  assert.equal(reactionCalls[2].method, 'remove');
  assert.deepEqual(reactionCalls[2].body, {
    channel: 'D100',
    timestamp: '1700.0001',
    name: 'eyes',
  });
  assert.equal(diagnostics[0].scope, 'ack_reaction');
  assert.equal(posted[0].text, 'Still delivered without reactions:write');
  assert.equal(
    runtime.statuses.some((s) => s.status === 'error'),
    false,
  );

  await coord.cleanup();
});

test('ack reaction skips reactions.add when Completed feedback arrives before submitInbound resolves', async () => {
  const fake = createFakeTimers();
  const ws = createMockWs();
  const reactionCalls = [];
  let resolveInbound;
  let deliverCompleted = false;

  const secret = proto.serializeSlackCredentials({
    botToken: syntheticBotToken('race'),
    appToken: syntheticAppToken('race'),
  });
  const runtime = createMockRuntime([makeWorkerAccount()], () => secret);
  runtime.client.submitInbound = (input) => {
    runtime.inbounds.push(input);
    return new Promise((resolve) => {
      resolveInbound = () =>
        resolve({ outcome: 'accepted', sequence: 66, feedbackStage: 'accepted' });
    });
  };
  runtime.client.pullOutbox = async () => {
    if (!deliverCompleted) return { kind: 'ready', items: [], feedback: [] };
    deliverCompleted = false;
    return {
      kind: 'ready',
      items: [],
      feedback: [
        {
          sequence: 66,
          conversationId: 'D100',
          senderId: 'U100',
          replyTarget: {
            kind: 'slack',
            channel: 'D100',
            channelType: 'im',
            messageTs: '1700.0066',
          },
          stage: 'completed',
          updatedAt: 2,
        },
      ],
    };
  };

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/auth.test')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, user_id: 'U_BOT', user: 'maka' }),
        };
      }
      if (req.url.endsWith('/apps.connections.open')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: true, url: 'wss://wss-primary.slack.com/link?ticket=race' }),
        };
      }
      if (req.url.endsWith('/reactions.add') || req.url.endsWith('/reactions.remove')) {
        reactionCalls.push(req.url);
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ok: true }) };
      }
      throw new Error(`unexpected ${req.url}`);
    },
  };

  const coord = new workerMod.SlackRuntimeCoordinator(
    runtime.client,
    http,
    ws.client,
    {},
    fake.timers,
  );
  await coord.reconcileNow();
  await waitFor(() => ws.events.connects.length === 1, 'ws connected');
  ws.pushText(1, { type: 'hello' });
  await waitFor(() => runtime.statuses.some((s) => s.status === 'connected'), 'connected');

  ws.pushText(1, {
    envelope_id: 'env-race',
    type: 'events_api',
    payload: {
      type: 'event_callback',
      event_id: 'EvRace',
      event: {
        type: 'message',
        channel: 'D100',
        channel_type: 'im',
        user: 'U100',
        text: '/baka',
        ts: '1700.0066',
      },
    },
  });
  await waitFor(() => Boolean(resolveInbound), 'submitInbound in flight');

  deliverCompleted = true;
  await fake.advanceBy(2_000);
  await waitFor(() => runtime.feedbackAcks.some((a) => a.throughSequence >= 66), 'completed acked');

  resolveInbound();
  await flushMicrotasks();
  assert.equal(reactionCalls.length, 0);
  await coord.cleanup();
});
