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

const syntheticClientId = ['ding', 'test', 'client', '01'].join('_');
const syntheticSecret = ['sec', 'test', 'dingtalk', '9999'].join('_');
const syntheticTokenA = ['tok', 'alpha', '1111'].join('_');
const syntheticTokenB = ['tok', 'beta', '2222'].join('_');
const syntheticTicket = ['tkt', 'stream', '5555'].join('_');

test('normalizeApiBaseUrl and buildStreamWsUrl enforce HTTPS/WSS and SSRF protections', () => {
  assert.equal(protocol.normalizeApiBaseUrl(''), 'https://api.dingtalk.com');
  assert.equal(
    protocol.normalizeApiBaseUrl('https://proxy.corp.example/dingtalk///'),
    'https://proxy.corp.example/dingtalk',
  );
  assert.throws(() => protocol.normalizeApiBaseUrl('http://api.dingtalk.com'));
  assert.throws(() => protocol.normalizeApiBaseUrl('https://169.254.169.254/latest'));
  assert.throws(() => protocol.normalizeApiBaseUrl('https://10.0.0.5/api'));
  assert.throws(() => protocol.normalizeApiBaseUrl('https://api.dingtalk.com?foo=bar'));
  assert.throws(() => protocol.normalizeApiBaseUrl('https://user:pass@api.dingtalk.com'));
  assert.throws(() => protocol.normalizeApiBaseUrl('http://127.0.0.1:9000'));
  assert.equal(
    protocol.normalizeApiBaseUrl('http://127.0.0.1:9000/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:9000',
  );

  const wsUrl = protocol.buildStreamWsUrl(
    'wss://wss-open-connection.dingtalk.com:443/connect',
    syntheticTicket,
  );
  assert.equal(
    wsUrl,
    `wss://wss-open-connection.dingtalk.com/connect?ticket=${encodeURIComponent(syntheticTicket)}`,
  );
  assert.throws(() => protocol.buildStreamWsUrl('ws://127.0.0.1:9000/ws', syntheticTicket));
  assert.throws(() => protocol.buildStreamWsUrl('wss://192.168.1.2/ws', syntheticTicket));
  assert.equal(
    protocol.buildStreamWsUrl('ws://127.0.0.1:9000/ws', syntheticTicket, {
      allowLoopbackHttp: true,
    }),
    `ws://127.0.0.1:9000/ws?ticket=${encodeURIComponent(syntheticTicket)}`,
  );
});

test('isTrustedSessionWebhookUrl accepts DingTalk HTTPS domains and same-origin API base, rejects SSRF targets', () => {
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'https://oapi.dingtalk.com/robot/sendBySession?session=abc',
      'https://api.dingtalk.com',
    ),
    true,
  );
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'https://proxy.corp.example/webhook/1',
      'https://proxy.corp.example/api',
    ),
    true,
  );
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'http://127.0.0.1:18080/session-webhook',
      'http://127.0.0.1:18080',
      { allowLoopbackHttp: true },
    ),
    true,
  );

  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'http://oapi.dingtalk.com/robot/sendBySession?session=abc',
      'https://api.dingtalk.com',
    ),
    false,
  );
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'https://evil.example.com/steal',
      'https://api.dingtalk.com',
    ),
    false,
  );
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'http://169.254.169.254/latest/meta-data/',
      'https://api.dingtalk.com',
      { allowLoopbackHttp: true },
    ),
    false,
  );
});

test('AccessTokenManager caches, refreshes 5 minutes early, and surfaces fatal auth errors', async () => {
  let now = 1_000_000;
  let calls = 0;
  const http = {
    async fetch(req) {
      calls += 1;
      assert.equal(req.url, 'https://api.dingtalk.com/v1.0/oauth2/accessToken');
      const body = JSON.parse(req.body);
      assert.equal(body.appKey, syntheticClientId);
      assert.equal(body.appSecret, syntheticSecret);
      return {
        status: 200,
        ok: true,
        headers: {},
        body: JSON.stringify({
          accessToken: calls === 1 ? syntheticTokenA : syntheticTokenB,
          expireIn: 7200,
        }),
      };
    },
  };

  const mgr = new protocol.AccessTokenManager(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    syntheticSecret,
    { now: () => now },
  );
  const [t1, t2] = await Promise.all([mgr.getToken(), mgr.getToken()]);
  assert.equal(t1, syntheticTokenA);
  assert.equal(t2, syntheticTokenA);
  assert.equal(calls, 1);

  now += 6_800_000;
  assert.equal(await mgr.getToken(), syntheticTokenA);
  assert.equal(calls, 1);

  now += 200_000;
  assert.equal(await mgr.getToken(), syntheticTokenB);
  assert.equal(calls, 2);

  const authFailMgr = new protocol.AccessTokenManager(
    {
      async fetch() {
        return {
          status: 401,
          ok: false,
          headers: {},
          body: JSON.stringify({
            code: 'invalidParameter.appSecret.invalid',
            message: 'invalid appSecret',
          }),
        };
      },
    },
    'https://api.dingtalk.com',
    syntheticClientId,
    syntheticSecret,
  );
  await assert.rejects(
    () => authFailMgr.getToken(),
    (err) =>
      err instanceof protocol.DingTalkProtocolError && err.kind === 'auth_error' && !err.retryable,
  );
});

test('Stream frame parsing, ping opaque ACK, and group @Bot stripping work cleanly', () => {
  const pingFrame = protocol.parseStreamFrame(
    JSON.stringify({
      specVersion: '1.0',
      type: 'SYSTEM',
      headers: { topic: 'ping', messageId: 'ping-1' },
      data: '{"opaque":"keep-me-verbatim"}',
    }),
  );
  assert.ok(pingFrame);
  assert.deepEqual(protocol.buildPingAckFrame(pingFrame), {
    code: 200,
    headers: { contentType: 'application/json', messageId: 'ping-1' },
    message: 'OK',
    data: '{"opaque":"keep-me-verbatim"}',
  });

  const groupMsg = protocol.parseDingTalkBotMessage(
    JSON.stringify({
      msgId: 'msg-group-1',
      conversationType: '2',
      conversationId: 'cid-group-1',
      senderStaffId: 'staff-001',
      senderId: 'raw-001',
      senderNick: 'Alice',
      robotCode: syntheticClientId,
      sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=s1',
      sessionWebhookExpiredTime: 1_900_000_000_000,
      msgtype: 'text',
      text: { content: '  @MakaBot\u2005 please ask @Bob to review  ' },
    }),
    'p2p_and_group_mentions',
  );
  assert.ok(groupMsg);
  assert.equal(groupMsg.chatType, 'group');
  assert.equal(groupMsg.senderId, 'staff-001');
  assert.equal(groupMsg.text, 'please ask @Bob to review');

  const droppedGroup = protocol.parseDingTalkBotMessage(
    JSON.stringify({
      msgId: 'msg-group-2',
      conversationType: '2',
      conversationId: 'cid-group-1',
      senderStaffId: 'staff-001',
      text: { content: ' hello ' },
    }),
    'p2p',
  );
  assert.equal(droppedGroup, null);
});

test('sendDingTalkTextChunk uses trusted sessionWebhook, falls back to OpenAPI on expiry/SSRF/proactive, and handles 429 + 401 refresh', async () => {
  let now = 2_000_000;
  const requests = [];
  let tokenFetches = 0;
  let openApiCalls = 0;

  const http = {
    async fetch(req) {
      requests.push(req);
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        tokenFetches += 1;
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            accessToken: tokenFetches === 1 ? syntheticTokenA : syntheticTokenB,
            expireIn: 7200,
          }),
        };
      }
      if (req.url.startsWith('https://oapi.dingtalk.com/robot/sendBySession')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ errcode: 0 }) };
      }
      if (req.url.endsWith('/v1.0/robot/oToMessages/batchSend')) {
        openApiCalls += 1;
        if (openApiCalls === 1) {
          return {
            status: 401,
            ok: false,
            headers: {},
            body: JSON.stringify({ code: 'InvalidAuthentication', message: 'expired' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ processQueryKey: 'q1' }),
        };
      }
      if (req.url.endsWith('/v1.0/robot/groupMessages/send')) {
        return {
          status: 429,
          ok: false,
          headers: { 'Retry-After': '7' },
          body: JSON.stringify({ code: 'TooManyRequests', message: 'slow down' }),
        };
      }
      return { status: 404, ok: false, headers: {}, body: '{}' };
    },
  };

  const tokenMgr = new protocol.AccessTokenManager(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    syntheticSecret,
    { now: () => now },
  );

  // 1. Valid unexpired sessionWebhook
  const viaWebhook = await protocol.sendDingTalkTextChunk(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    tokenMgr,
    {
      conversationId: 'cid-1',
      chatType: 'p2p',
      senderId: 'staff-1',
      sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=valid',
      sessionWebhookExpiredTime: now + 60_000,
    },
    'hello webhook',
    { now: () => now },
  );
  assert.equal(viaWebhook, 'webhook');

  // 2. Untrusted SSRF webhook -> falls back to OpenAPI p2p batchSend + refreshes expired token once
  const viaOpenApi = await protocol.sendDingTalkTextChunk(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    tokenMgr,
    {
      conversationId: 'cid-1',
      chatType: 'p2p',
      senderId: 'staff-1',
      sessionWebhook: 'https://evil.example.com/ssrf',
      sessionWebhookExpiredTime: now + 60_000,
    },
    'hello openapi',
    { now: () => now },
  );
  assert.equal(viaOpenApi, 'openapi');
  assert.equal(tokenFetches, 2);
  assert.ok(!requests.some((r) => r.url.includes('evil.example.com')));

  // 3. Proactive group send with HTTP 429 -> surfaces bounded Retry-After
  await assert.rejects(
    () =>
      protocol.sendDingTalkTextChunk(
        http,
        'https://api.dingtalk.com',
        syntheticClientId,
        tokenMgr,
        {
          conversationId: 'cid-group-1',
          chatType: 'group',
          senderId: 'staff-1',
          sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=valid',
          sessionWebhookExpiredTime: now + 60_000,
        },
        'proactive group update',
        { preferOpenApi: true, now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'rate_limited' &&
      err.retryable === true &&
      err.retryAfterMs === 7_000,
  );
});

test('splitOutboundText splits cleanly and redactDiagnostic scrubs secrets and tickets', () => {
  const longText = `${'a'.repeat(50)}\n\n${'b'.repeat(50)}\n${'c'.repeat(50)}`;
  const parts = protocol.splitOutboundText(longText, 70);
  assert.ok(parts.length >= 2);
  assert.ok(parts.every((p) => Array.from(p).length <= 70));

  const scrubbed = protocol.redactDiagnostic(
    `failed with ${syntheticSecret} at wss://host/ws?ticket=${syntheticTicket}`,
    [syntheticSecret],
  );
  assert.ok(!scrubbed.includes(syntheticSecret));
  assert.ok(!scrubbed.includes(syntheticTicket));
});
