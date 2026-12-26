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

test('resolveFeishuBaseUrl and validateFeishuWebSocketUrl block SSRF ranges and enforce WS domain suffixes', () => {
  assert.equal(protocol.resolveFeishuBaseUrl('feishu'), 'https://open.feishu.cn');
  assert.equal(protocol.resolveFeishuBaseUrl('lark'), 'https://open.larksuite.com');
  assert.equal(
    protocol.resolveFeishuBaseUrl('custom', 'https://feishu.internal.example.com/api///'),
    'https://feishu.internal.example.com/api',
  );

  for (const bad of [
    'http://open.feishu.cn',
    'https://user:pass@open.feishu.cn',
    'https://open.feishu.cn?a=1',
    'https://127.0.0.1:8443',
    'https://127.1.2.3',
    'https://0.0.0.0',
    'https://169.254.169.254',
    'https://localhost',
    'https://sub.localhost',
    'https://[::1]',
    'https://[::]',
    'https://[fe80::1]',
    'https://[::ffff:127.0.0.1]',
    'https://[::ffff:169.254.169.254]',
  ]) {
    assert.throws(() => protocol.resolveFeishuBaseUrl('custom', bad), `expected reject: ${bad}`);
  }

  // Loopback http allowed only with explicit opt-in for tests
  assert.equal(
    protocol.resolveFeishuBaseUrl('custom', 'http://127.0.0.1:8080/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:8080',
  );
  assert.throws(() =>
    protocol.resolveFeishuBaseUrl('custom', 'http://example.com', { allowLoopbackHttp: true }),
  );

  // WS domain suffix & SSRF checks
  assert.equal(
    protocol.validateFeishuWebSocketUrl('wss://msg-frontier.feishu.cn/ws/v2', { domain: 'feishu' }),
    'wss://msg-frontier.feishu.cn/ws/v2',
  );
  assert.throws(() =>
    protocol.validateFeishuWebSocketUrl('wss://evil.example.com/ws', { domain: 'feishu' }),
  );
  assert.throws(() =>
    protocol.validateFeishuWebSocketUrl('wss://msg-frontier.feishu.cn/ws', { domain: 'lark' }),
  );
  assert.equal(
    protocol.validateFeishuWebSocketUrl('wss://msg-frontier.larksuite.com/ws/v2', {
      domain: 'lark',
    }),
    'wss://msg-frontier.larksuite.com/ws/v2',
  );
  assert.throws(() =>
    protocol.validateFeishuWebSocketUrl('wss://169.254.169.254/ws', { domain: 'custom' }),
  );
});

test('TenantTokenManager caches tokens, coalesces concurrent refreshes on 99991663, and marks auth 401/403 non-retryable', async () => {
  let now = 1_000_000;
  let tokenFetches = 0;
  let forceExpiredForToken1 = true;

  const http = {
    async fetch(req) {
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        const body = JSON.parse(req.body);
        if (body.app_secret === 'bad_401') {
          return { status: 401, ok: false, headers: {}, body: 'unauthorized' };
        }
        tokenFetches += 1;
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({
            code: 0,
            tenant_access_token: `t-token-${tokenFetches}`,
            expire: 100,
          }),
        };
      }
      if (req.url.includes('/open-apis/im/v1/messages')) {
        if (req.headers.Authorization === 'Bearer t-token-1' && forceExpiredForToken1) {
          return {
            status: 200,
            ok: true,
            headers: {},
            body: JSON.stringify({ code: 99991663, msg: 'invalid tenant_access_token' }),
          };
        }
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, data: { message_id: 'om_sent_1' } }),
        };
      }
      throw new Error(`unexpected url: ${req.url}`);
    },
  };

  const mgr = new protocol.TenantTokenManager(
    http,
    'https://open.feishu.cn',
    'cli_test',
    'sec_ok',
    {
      now: () => now,
    },
  );

  // Two concurrent callers hit 99991663 on t-token-1 -> must refresh ONLY ONCE to t-token-2!
  await mgr.getToken();
  assert.equal(tokenFetches, 1);
  const [r1, r2] = await Promise.all([
    protocol.sendFeishuTextMessage(
      http,
      'https://open.feishu.cn',
      mgr,
      { chatId: 'oc_1', receiveIdType: 'chat_id' },
      'a',
    ),
    protocol.sendFeishuTextMessage(
      http,
      'https://open.feishu.cn',
      mgr,
      { chatId: 'oc_1', receiveIdType: 'chat_id' },
      'b',
    ),
  ]);
  assert.equal(r1.messageId, 'om_sent_1');
  assert.equal(r2.messageId, 'om_sent_1');
  assert.equal(tokenFetches, 2);

  // Proactive renewal after 75s
  now += 80_000;
  assert.equal(await mgr.getToken(), 't-token-3');
  assert.equal(tokenFetches, 3);

  // Auth endpoint 401 -> auth_error (retryable: false), NOT token_expired
  const badMgr = new protocol.TenantTokenManager(
    http,
    'https://open.feishu.cn',
    'cli_test',
    'bad_401',
  );
  await assert.rejects(
    () => badMgr.getToken(),
    (err) =>
      err instanceof protocol.FeishuProtocolError && err.kind === 'auth_error' && !err.retryable,
  );
});

test('extractMessageText and parseFeishuInboundEvent fail closed on missing botOpenId and strip only bot mentions', () => {
  const encodeEvent = (overrides = {}) =>
    new TextEncoder().encode(
      JSON.stringify({
        schema: '2.0',
        header: { event_id: 'evt_1', event_type: 'im.message.receive_v1' },
        event: {
          sender: {
            sender_id: { open_id: 'ou_user_1' },
            sender_type: 'user',
            ...(overrides.sender ?? {}),
          },
          message: {
            message_id: 'om_msg_1',
            chat_id: 'oc_chat_1',
            chat_type: 'group',
            message_type: 'text',
            content: JSON.stringify({ text: '@_user_1 @_user_2 summarize' }),
            mentions: [
              { key: '@_user_1', id: { open_id: 'ou_bot' }, name: 'Maka' },
              { key: '@_user_2', id: { open_id: 'ou_bob' }, name: 'Bob' },
            ],
            ...(overrides.message ?? {}),
          },
        },
      }),
    );

  // Missing botOpenId -> fail closed for group messages!
  assert.equal(
    protocol.parseFeishuInboundEvent(encodeEvent(), 'p2p_and_group_mentions', null),
    null,
  );

  // Known botOpenId -> accepted, only bot mention key stripped (Bob's @_user_2 stays intact)
  const accepted = protocol.parseFeishuInboundEvent(
    encodeEvent(),
    'p2p_and_group_mentions',
    'ou_bot',
  );
  assert.ok(accepted);
  assert.equal(accepted.text, '@_user_2 summarize');

  // Localized post rich text
  const localizedPost = JSON.stringify({
    zh_cn: { title: '周报', content: [[{ tag: 'text', text: '已完成联调' }]] },
  });
  assert.equal(protocol.extractMessageText('post', localizedPost), '周报\n已完成联调');
});

test('truncateUtf8Safe and splitOutboundText preserve code-point boundaries and UTF-8 byte limits', () => {
  const emojis = '🚀'.repeat(10); // 40 UTF-8 bytes
  const cut = protocol.truncateUtf8Safe(emojis, 15); // fits 3 emojis = 12 bytes
  assert.equal(cut, '🚀'.repeat(3));
  assert.ok(new TextEncoder().encode(cut).byteLength <= 15);

  const chunks = protocol.splitOutboundText('🚀'.repeat(15), 6);
  assert.deepEqual(chunks, ['🚀'.repeat(6), '🚀'.repeat(6), '🚀'.repeat(3)]);
});

test('FrameReassembler enforces maxMessageBytes and maxTotalBytes with exact bufferedBytes accounting', () => {
  let now = 10_000;
  const r = new protocol.FrameReassembler({
    now: () => now,
    ttlMs: 5_000,
    maxMessageBytes: 10,
    maxTotalBytes: 12,
  });
  const b6 = new Uint8Array(6).fill(65);
  const b5 = new Uint8Array(5).fill(66);

  // m1 gets 6 bytes (buffered=6), m2 gets 5 bytes (buffered=11)
  assert.equal(r.push('m1', 2, 0, b6), null);
  assert.equal(r.totalBufferedBytes(), 6);
  assert.equal(r.push('m2', 2, 0, b5), null);
  assert.equal(r.totalBufferedBytes(), 11);

  // m3 gets 6 bytes -> exceeds maxTotalBytes=12 -> evicts oldest m1 (6), buffered becomes 5+6=11
  assert.equal(r.push('m3', 2, 0, b6), null);
  assert.equal(r.totalBufferedBytes(), 11);

  // Completing m2 with 1 byte (11+1 <= maxTotalBytes=12) frees m2's bytes leaving m3 (6)
  const merged = r.push('m2', 2, 1, new Uint8Array(1).fill(67));
  assert.ok(merged);
  assert.equal(merged.byteLength, 6);
  assert.equal(r.totalBufferedBytes(), 6);

  // Oversized second chunk for m3 (6+6 > maxMessageBytes=10) drops m3 and frees its bytes -> 0
  assert.equal(r.push('m3', 2, 1, b6), null);
  assert.equal(r.totalBufferedBytes(), 0);
});

test('group post rich-text strips @bot placeholder keys and open_id while preserving other mentions', () => {
  const mentions = [
    { key: '@_user_1', id: { open_id: 'ou_bot' }, name: 'Maka' },
    { key: '@_user_2', id: { open_id: 'ou_bob' }, name: 'Bob' },
  ];
  const encodePostEvent = (content) =>
    new TextEncoder().encode(
      JSON.stringify({
        schema: '2.0',
        header: { event_id: 'evt_post_1', event_type: 'im.message.receive_v1' },
        event: {
          sender: { sender_id: { open_id: 'ou_alice' }, sender_type: 'user' },
          message: {
            message_id: 'om_post_1',
            chat_id: 'oc_group_1',
            chat_type: 'group',
            message_type: 'post',
            content: JSON.stringify(content),
            mentions,
          },
        },
      }),
    );

  // Placeholder key @_user_1 in user_id and direct open_id match are stripped; Bob stays
  const withPlaceholderAndOpenId = protocol.parseFeishuInboundEvent(
    encodePostEvent({
      zh_cn: {
        content: [
          [
            { tag: 'at', user_id: '@_user_1', user_name: 'Maka' },
            { tag: 'text', text: ' ' },
            { tag: 'at', open_id: 'ou_bot', user_name: 'Maka' },
            { tag: 'text', text: ' ' },
            { tag: 'at', user_id: '@_user_2', user_name: 'Bob' },
            { tag: 'text', text: ' please review' },
          ],
        ],
      },
    }),
    'p2p_and_group_mentions',
    'ou_bot',
  );
  assert.ok(withPlaceholderAndOpenId);
  assert.equal(withPlaceholderAndOpenId.text, '@Bob please review');

  // Mention-only post rich text (only @Bot + whitespace) is filtered out as empty
  const botOnlyPost = protocol.parseFeishuInboundEvent(
    encodePostEvent({
      content: [
        [
          { tag: 'at', user_id: '@_user_1', user_name: 'Maka' },
          { tag: 'text', text: '   ' },
        ],
      ],
    }),
    'p2p_and_group_mentions',
    'ou_bot',
  );
  assert.equal(botOnlyPost, null);
});

test('fetchWsEndpoint classifies Feishu WS protocol codes per official SDK semantics', async () => {
  const cases = [
    { status: 200, body: { code: 1, msg: 'SystemBusy' }, kind: 'api_error', retryable: true },
    {
      status: 200,
      body: { code: 1000040343, msg: 'InternalError' },
      kind: 'api_error',
      retryable: true,
    },
    {
      status: 200,
      body: { code: 1000040350, msg: 'ExceedConnLimit' },
      kind: 'auth_error',
      retryable: false,
    },
    { status: 200, body: { code: 403, msg: 'Forbidden' }, kind: 'auth_error', retryable: false },
    { status: 200, body: { code: 514, msg: 'AuthFailed' }, kind: 'auth_error', retryable: false },
    { status: 403, body: { code: 403, msg: 'Forbidden' }, kind: 'auth_error', retryable: false },
  ];

  for (const c of cases) {
    const http = {
      async fetch() {
        return {
          status: c.status,
          ok: c.status >= 200 && c.status < 300,
          headers: {},
          body: JSON.stringify(c.body),
        };
      },
    };
    await assert.rejects(
      () => protocol.fetchWsEndpoint(http, 'https://open.feishu.cn', 'cli_a', 'sec_a'),
      (err) =>
        err instanceof protocol.FeishuProtocolError &&
        err.kind === c.kind &&
        err.retryable === c.retryable,
      `expected code=${c.body.code} status=${c.status} to be ${c.kind} retryable=${c.retryable}`,
    );
  }
});

test('redactDiagnostic strips control characters, scrubs secrets/tokens, and caps UTF-8 bytes', () => {
  const msg = protocol.redactDiagnostic(
    'err\r\n\t\u0000\u001b\u007f Bearer demo-tok-123 t-sample-token-placeholder myDemoKey',
    ['myDemoKey'],
  );
  assert.equal(/[\u0000-\u001f\u007f-\u009f]/.test(msg), false);
  assert.equal(msg.includes('demo-tok-123'), false);
  assert.equal(msg.includes('t-sample-token-placeholder'), false);
  assert.equal(msg.includes('myDemoKey'), false);
});

test('downloadFeishuMessageResource refreshes token when Feishu returns HTTP 400 with TOKEN_INVALID_CODES', async () => {
  let tokenCount = 0;
  let resourceCalls = 0;
  const http = {
    async fetch(req) {
      if (req.url.includes('tenant_access_token')) {
        tokenCount += 1;
        return {
          status: 200,
          ok: true,
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ code: 0, tenant_access_token: `tok-${tokenCount}`, expire: 7200 }),
        };
      }
      resourceCalls += 1;
      if (resourceCalls === 1) {
        return {
          status: 400,
          ok: false,
          headers: { 'content-type': 'application/json; charset=utf-8' },
          body: Buffer.from(
            JSON.stringify({ code: 99991663, msg: 'invalid tenant_access_token' }),
          ).toString('base64'),
        };
      }
      assert.equal(req.headers?.Authorization, 'Bearer tok-2');
      return {
        status: 200,
        ok: true,
        headers: { 'content-type': 'image/png' },
        body: Buffer.from('PNG-OK').toString('base64'),
      };
    },
  };
  const tm = new protocol.TenantTokenManager(http, 'https://open.feishu.cn', 'cli_a', 'sec_a');
  const out = await protocol.downloadFeishuMessageResource(
    http,
    'https://open.feishu.cn',
    tm,
    'om_1',
    {
      fileKey: 'img_1',
      resourceType: 'image',
      name: 'a.png',
      mimeType: 'image/png',
      kind: 'image',
    },
  );
  assert.equal(tokenCount, 2);
  assert.equal(resourceCalls, 2);
  assert.equal(out.mimeType, 'image/png');
  assert.equal(Buffer.from(out.dataBase64, 'base64').toString('utf8'), 'PNG-OK');
});

test('addFeishuMessageReaction and deleteFeishuMessageReaction use OnIt and reaction_id', async () => {
  const calls = [];
  const http = {
    async fetch(req) {
      calls.push({
        method: req.method,
        url: req.url,
        body: req.body ? JSON.parse(req.body) : null,
      });
      if (req.url.endsWith('/open-apis/auth/v3/tenant_access_token/internal')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, tenant_access_token: 'tok-rx', expire: 7200 }),
        };
      }
      if (req.method === 'POST' && req.url.endsWith('/open-apis/im/v1/messages/om_1/reactions')) {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ code: 0, data: { reaction_id: 'rx_99' } }),
        };
      }
      if (
        req.method === 'DELETE' &&
        req.url.endsWith('/open-apis/im/v1/messages/om_1/reactions/rx_99')
      ) {
        return { status: 200, ok: true, headers: {}, body: JSON.stringify({ code: 0, data: {} }) };
      }
      throw new Error(`unexpected ${req.method} ${req.url}`);
    },
  };
  const tokenManager = new protocol.TenantTokenManager(
    http,
    'https://open.feishu.cn',
    'cli_1',
    'sec_1',
  );
  const rxId = await protocol.addFeishuMessageReaction(
    http,
    'https://open.feishu.cn',
    tokenManager,
    'om_1',
  );
  assert.equal(rxId, 'rx_99');
  await protocol.deleteFeishuMessageReaction(
    http,
    'https://open.feishu.cn',
    tokenManager,
    'om_1',
    'rx_99',
  );

  const postCall = calls.find((c) => c.url.endsWith('/reactions'));
  assert.deepEqual(postCall.body, { reaction_type: { emoji_type: 'OnIt' } });
  assert.ok(calls.some((c) => c.method === 'DELETE' && c.url.endsWith('/reactions/rx_99')));
});
