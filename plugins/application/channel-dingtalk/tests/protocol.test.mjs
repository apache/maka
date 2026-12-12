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

test('normalizeApiBaseUrl and buildStreamWsUrl enforce HTTPS/WSS, domain binding, and IPv4/IPv6 SSRF protections', () => {
  assert.equal(protocol.normalizeApiBaseUrl(''), 'https://api.dingtalk.com');
  assert.equal(
    protocol.normalizeApiBaseUrl('https://proxy.corp.example/dingtalk///'),
    'https://proxy.corp.example/dingtalk',
  );
  for (const badBase of [
    'http://api.dingtalk.com',
    'https://169.254.169.254/latest',
    'https://10.0.0.5/api',
    'https://api.dingtalk.com?foo=bar',
    'https://user:pass@api.dingtalk.com',
    'http://127.0.0.1:9000',
    'https://[::ffff:127.0.0.1]/api',
    'https://[::127.0.0.1]/api',
    'https://[64:ff9b::127.0.0.1]/api',
    'https://[100::1]/api',
  ]) {
    assert.throws(() => protocol.normalizeApiBaseUrl(badBase), badBase);
  }
  assert.equal(
    protocol.normalizeApiBaseUrl('http://127.0.0.1:9000/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:9000',
  );

  const wsUrl = protocol.buildStreamWsUrl(
    'wss://wss-open-connection.dingtalk.com:443/connect',
    syntheticTicket,
    'https://api.dingtalk.com',
  );
  assert.equal(
    wsUrl,
    `wss://wss-open-connection.dingtalk.com/connect?ticket=${encodeURIComponent(syntheticTicket)}`,
  );

  for (const badWs of [
    'ws://127.0.0.1:9000/ws',
    'wss://192.168.1.2/ws',
    'wss://evil.example.com/steal',
    'wss://evil-dingtalk.com/connect',
    'wss://dingtalk.com.evil.com/connect',
    'wss://.dingtalk.com/connect',
    'wss://wss-open-connection.dingtalk.com:8443/connect',
    'wss://wss-open-connection.dingtalk.com/connect#frag',
    'wss://[::ffff:127.0.0.1]/connect',
    'wss://[::127.0.0.1]/connect',
    'wss://[64:ff9b::127.0.0.1]/connect',
  ]) {
    assert.throws(
      () => protocol.buildStreamWsUrl(badWs, syntheticTicket, 'https://api.dingtalk.com'),
      badWs,
    );
  }

  assert.equal(
    protocol.buildStreamWsUrl(
      'wss://proxy.corp.example/stream',
      syntheticTicket,
      'https://proxy.corp.example/api',
    ),
    `wss://proxy.corp.example/stream?ticket=${encodeURIComponent(syntheticTicket)}`,
  );
  assert.equal(
    protocol.buildStreamWsUrl(
      'wss://wss-open-connection.dingtalk.com/connect',
      syntheticTicket,
      'https://proxy.corp.example/api',
    ),
    `wss://wss-open-connection.dingtalk.com/connect?ticket=${encodeURIComponent(syntheticTicket)}`,
  );
  assert.throws(() =>
    protocol.buildStreamWsUrl(
      'wss://evil.example.com/stream',
      syntheticTicket,
      'https://proxy.corp.example/api',
    ),
  );
  assert.equal(
    protocol.buildStreamWsUrl('ws://127.0.0.1:9000/ws', syntheticTicket, 'http://127.0.0.1:9000', {
      allowLoopbackHttp: true,
    }),
    `ws://127.0.0.1:9000/ws?ticket=${encodeURIComponent(syntheticTicket)}`,
  );
});

test('isTrustedSessionWebhookUrl accepts DingTalk HTTPS default port and same-origin API base, rejects SSRF and port/label bypasses', () => {
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'https://oapi.dingtalk.com/robot/sendBySession?session=abc',
      'https://api.dingtalk.com',
    ),
    true,
  );
  assert.equal(
    protocol.isTrustedSessionWebhookUrl(
      'https://oapi.dingtalk.com:443/robot/sendBySession?session=abc',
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

  for (const untrusted of [
    'http://oapi.dingtalk.com/robot/sendBySession?session=abc',
    'https://oapi.dingtalk.com:8443/robot/sendBySession?session=abc',
    'https://.dingtalk.com/robot/send',
    'https://evil-dingtalk.com/robot/send',
    'https://dingtalk.com.evil.com/robot/send',
    'https://user@oapi.dingtalk.com/robot/send',
    'https://oapi.dingtalk.com@evil.com/robot/send',
    'https://evil.example.com/steal',
    'http://169.254.169.254/latest/meta-data/',
    'https://[::ffff:127.0.0.1]/robot/send',
    'https://[::127.0.0.1]/robot/send',
    'https://[64:ff9b::127.0.0.1]/robot/send',
  ]) {
    assert.equal(
      protocol.isTrustedSessionWebhookUrl(untrusted, 'https://api.dingtalk.com', {
        allowLoopbackHttp: true,
      }),
      false,
      untrusted,
    );
  }
});

test('AccessTokenManager and openStreamConnection classify HTTP 200 numeric errcode and fatal auth errors', async () => {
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

  const auth200Mgr = new protocol.AccessTokenManager(
    {
      async fetch() {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ errcode: 40001, errmsg: 'invalid secret' }),
        };
      },
    },
    'https://api.dingtalk.com',
    syntheticClientId,
    syntheticSecret,
  );
  await assert.rejects(
    () => auth200Mgr.getToken(),
    (err) =>
      err instanceof protocol.DingTalkProtocolError && err.kind === 'auth_error' && !err.retryable,
  );

  await assert.rejects(
    () =>
      protocol.openStreamConnection(
        {
          async fetch() {
            return {
              status: 200,
              ok: true,
              headers: {},
              body: JSON.stringify({ errcode: 40089, errmsg: 'invalid appKey' }),
            };
          },
        },
        'https://api.dingtalk.com',
        syntheticClientId,
        syntheticSecret,
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError && err.kind === 'auth_error' && !err.retryable,
  );
});

test('Stream frame parsing, ping opaque ACK, isInAtList filtering, and group mention preservation work cleanly', () => {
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
      isInAtList: true,
      sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=s1',
      sessionWebhookExpiredTime: 1_900_000_000_000,
      msgtype: 'text',
      text: { content: ' \u2005@Bob please review @README.md  ' },
    }),
    'p2p_and_group_mentions',
  );
  assert.ok(groupMsg);
  assert.equal(groupMsg.chatType, 'group');
  assert.equal(groupMsg.senderId, 'staff-001');
  assert.equal(groupMsg.text, '@Bob please review @README.md');

  const fileOnlyGroupMsg = protocol.parseDingTalkBotMessage(
    JSON.stringify({
      msgId: 'msg-group-file',
      conversationType: '2',
      conversationId: 'cid-group-1',
      senderStaffId: 'staff-001',
      isInAtList: true,
      msgtype: 'text',
      text: { content: '  @README.md  ' },
    }),
    'p2p_and_group_mentions',
  );
  assert.ok(fileOnlyGroupMsg);
  assert.equal(fileOnlyGroupMsg.text, '@README.md');

  const notInAtListGroup = protocol.parseDingTalkBotMessage(
    JSON.stringify({
      msgId: 'msg-group-unmentioned',
      conversationType: '2',
      conversationId: 'cid-group-1',
      senderStaffId: 'staff-001',
      isInAtList: false,
      text: { content: ' hello ' },
    }),
    'p2p_and_group_mentions',
  );
  assert.equal(notInAtListGroup, null);

  const droppedGroup = protocol.parseDingTalkBotMessage(
    JSON.stringify({
      msgId: 'msg-group-2',
      conversationType: '2',
      conversationId: 'cid-group-1',
      senderStaffId: 'staff-001',
      isInAtList: true,
      text: { content: ' hello ' },
    }),
    'p2p',
  );
  assert.equal(droppedGroup, null);
});

test('sendDingTalkTextChunk uses trusted sessionWebhook, falls back to OpenAPI, handles HTTP 200 errcode 40014/88, and uses fresh timestamps for HTTP-date Retry-After', async () => {
  let now = Date.UTC(2026, 11, 11, 12, 0, 0);
  const requests = [];
  let tokenFetches = 0;
  let openApiP2pCalls = 0;
  let openApiGroupCalls = 0;

  const http = {
    async fetch(req) {
      requests.push(req);
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        tokenFetches += 1;
        now += 2_000;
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
      if (req.url.includes('session=valid')) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ errcode: 0 }) };
      }
      if (req.url.includes('session=throttled')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ errcode: 88, errmsg: 'webhook throttled' }),
        };
      }
      if (req.url.endsWith('/v1.0/robot/oToMessages/batchSend')) {
        openApiP2pCalls += 1;
        if (openApiP2pCalls === 1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ errcode: 40014, errmsg: 'invalid access token' }),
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
        openApiGroupCalls += 1;
        if (openApiGroupCalls === 1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ errcode: 88, errmsg: 'rate limited' }),
          };
        }
        const retryAt = new Date(now + 5_000).toUTCString();
        return {
          status: 429,
          ok: false,
          headers: { 'Retry-After': retryAt },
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

  await assert.rejects(
    () =>
      protocol.sendDingTalkTextChunk(
        http,
        'https://api.dingtalk.com',
        syntheticClientId,
        tokenMgr,
        {
          conversationId: 'cid-1',
          chatType: 'p2p',
          senderId: 'staff-1',
          sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=throttled',
          sessionWebhookExpiredTime: now + 60_000,
        },
        'webhook rate limited',
        { now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'rate_limited' &&
      err.code === '88',
  );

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
        },
        'openapi 200 errcode 88',
        { preferOpenApi: true, now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'rate_limited' &&
      err.code === '88',
  );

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
        },
        'proactive group update',
        { preferOpenApi: true, now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'rate_limited' &&
      err.retryable === true &&
      err.retryAfterMs === 5_000,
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

test('sendDingTalkTextChunk checks batchSend flowControlledStaffIdList/invalidStaffIdList and webhook non-JSON/code error bodies', async () => {
  const now = Date.UTC(2026, 11, 12, 12, 0, 0);
  let batchMode = 'ok';
  const openApiHits = [];

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/v1.0/oauth2/accessToken')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ accessToken: syntheticTokenA, expireIn: 7200 }),
        };
      }
      if (req.url.includes('session=html')) {
        return { status: 200, ok: true, headers: {}, body: '<html>proxy login</html>' };
      }
      if (req.url.includes('session=code_err')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 'InvalidSession', message: 'webhook expired' }),
        };
      }
      if (req.url.includes('session=empty_code_88')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: '', errcode: 88, errmsg: 'rate limited' }),
        };
      }
      if (req.url.includes('session=zero_code_88')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, errcode: 88, errmsg: 'rate limited' }),
        };
      }
      if (req.url.endsWith('/v1.0/robot/oToMessages/batchSend')) {
        openApiHits.push(batchMode);
        if (batchMode === 'flow_controlled') {
          return {
            status: 200,
            ok: true,
            headers: { 'Retry-After': '4' },
            body: JSON.stringify({
              processQueryKey: 'q-fc',
              flowControlledStaffIdList: ['staff-1'],
            }),
          };
        }
        if (batchMode === 'invalid_staff') {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({
              processQueryKey: 'q-inv',
              invalidStaffIdList: ['staff-gone'],
            }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ processQueryKey: 'q-ok' }),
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

  const htmlFallback = await protocol.sendDingTalkTextChunk(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    tokenMgr,
    {
      conversationId: 'cid-1',
      chatType: 'p2p',
      senderId: 'staff-1',
      sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=html',
      sessionWebhookExpiredTime: now + 60_000,
    },
    'fallback on html',
    { now: () => now },
  );
  assert.equal(htmlFallback, 'openapi');

  const codeErrFallback = await protocol.sendDingTalkTextChunk(
    http,
    'https://api.dingtalk.com',
    syntheticClientId,
    tokenMgr,
    {
      conversationId: 'cid-1',
      chatType: 'p2p',
      senderId: 'staff-1',
      sessionWebhook: 'https://oapi.dingtalk.com/robot/sendBySession?session=code_err',
      sessionWebhookExpiredTime: now + 60_000,
    },
    'fallback on code error',
    { now: () => now },
  );
  assert.equal(codeErrFallback, 'openapi');
  assert.equal(openApiHits.length, 2);

  for (const sessionTag of ['empty_code_88', 'zero_code_88']) {
    await assert.rejects(
      () =>
        protocol.sendDingTalkTextChunk(
          http,
          'https://api.dingtalk.com',
          syntheticClientId,
          tokenMgr,
          {
            conversationId: 'cid-1',
            chatType: 'p2p',
            senderId: 'staff-1',
            sessionWebhook: `https://oapi.dingtalk.com/robot/sendBySession?session=${sessionTag}`,
            sessionWebhookExpiredTime: now + 60_000,
          },
          'rate limited webhook',
          { now: () => now },
        ),
      (err) =>
        err instanceof protocol.DingTalkProtocolError &&
        err.kind === 'rate_limited' &&
        err.code === '88' &&
        err.retryable === true,
    );
  }

  batchMode = 'flow_controlled';
  await assert.rejects(
    () =>
      protocol.sendDingTalkTextChunk(
        http,
        'https://api.dingtalk.com',
        syntheticClientId,
        tokenMgr,
        { conversationId: 'cid-1', chatType: 'p2p', senderId: 'staff-1' },
        'flow controlled p2p',
        { preferOpenApi: true, now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'rate_limited' &&
      err.code === 'flow_controlled' &&
      err.retryable === true &&
      err.retryAfterMs === 4_000,
  );

  batchMode = 'invalid_staff';
  await assert.rejects(
    () =>
      protocol.sendDingTalkTextChunk(
        http,
        'https://api.dingtalk.com',
        syntheticClientId,
        tokenMgr,
        { conversationId: 'cid-1', chatType: 'p2p', senderId: 'staff-gone' },
        'invalid target p2p',
        { preferOpenApi: true, now: () => now },
      ),
    (err) =>
      err instanceof protocol.DingTalkProtocolError &&
      err.kind === 'api_error' &&
      err.code === 'invalid_staff_id' &&
      err.retryable === false,
  );
});
