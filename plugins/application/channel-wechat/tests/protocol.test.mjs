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

test('normalizeIlinkBaseUrl accepts default and HTTPS hosts and rejects insecure endpoints', () => {
  assert.equal(protocol.normalizeIlinkBaseUrl(), 'https://ilinkai.weixin.qq.com');
  assert.equal(
    protocol.normalizeIlinkBaseUrl('https://sz.ilinkai.weixin.qq.com///'),
    'https://sz.ilinkai.weixin.qq.com',
  );
  assert.throws(
    () => protocol.normalizeIlinkBaseUrl('http://ilinkai.weixin.qq.com'),
    (err) => err.kind === 'invalid_endpoint',
  );
  assert.throws(
    () => protocol.normalizeIlinkBaseUrl('https://127.0.0.1:8443'),
    (err) => err.kind === 'invalid_endpoint',
  );
  assert.throws(
    () => protocol.normalizeIlinkBaseUrl('https://user:pass@ilinkai.weixin.qq.com'),
    (err) => err.kind === 'invalid_endpoint',
  );
  assert.equal(
    protocol.normalizeIlinkBaseUrl('http://127.0.0.1:18080/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:18080',
  );
});

test('validateDiscoveredBaseUrl allows weixin.qq.com subdomains and rejects foreign SSRF hosts', () => {
  assert.equal(
    protocol.validateDiscoveredBaseUrl(
      'https://hk.ilinkai.weixin.qq.com/api/',
      'https://ilinkai.weixin.qq.com',
    ),
    'https://hk.ilinkai.weixin.qq.com/api',
  );
  assert.throws(
    () =>
      protocol.validateDiscoveredBaseUrl(
        'https://evil-weixin.qq.com.attacker.test/',
        'https://ilinkai.weixin.qq.com',
      ),
    (err) => err.kind === 'invalid_endpoint',
  );
  assert.throws(
    () =>
      protocol.validateDiscoveredBaseUrl(
        'https://ilinkai.weixin.qq.com:8443/',
        'https://ilinkai.weixin.qq.com',
      ),
    (err) => err.kind === 'invalid_endpoint',
  );
});

test('QR start and poll URLs, headers, and decoders match WeChat iLink wire protocol', () => {
  assert.equal(
    protocol.buildGetQrCodeUrl('https://ilinkai.weixin.qq.com'),
    'https://ilinkai.weixin.qq.com/ilink/bot/get_bot_qrcode?bot_type=3',
  );
  assert.equal(
    protocol.buildPollQrStatusUrl('https://ilinkai.weixin.qq.com', 'qr_tok+1'),
    'https://ilinkai.weixin.qq.com/ilink/bot/get_qrcode_status?qrcode=qr_tok%2B1',
  );
  assert.deepEqual(protocol.buildPollQrStatusHeaders(), {
    'iLink-App-ClientVersion': '1',
  });

  const qr = protocol.decodeQrCodeResponse({
    ret: 0,
    qrcode: 'opaque-poll-token',
    qrcode_img_content: 'https://login.weixin.qq.com/l/abc123',
  });
  assert.deepEqual(qr, {
    qrToken: 'opaque-poll-token',
    qrContent: 'https://login.weixin.qq.com/l/abc123',
  });

  assert.deepEqual(
    protocol.decodeQrStatusResponse({ status: 'wait' }, 'https://ilinkai.weixin.qq.com'),
    { status: 'waiting' },
  );
  assert.deepEqual(
    protocol.decodeQrStatusResponse({ status: 'scaned' }, 'https://ilinkai.weixin.qq.com'),
    { status: 'scanned' },
  );
  assert.deepEqual(
    protocol.decodeQrStatusResponse({ status: 'expired' }, 'https://ilinkai.weixin.qq.com'),
    { status: 'expired' },
  );
  assert.deepEqual(
    protocol.decodeQrStatusResponse(
      {
        status: 'confirmed',
        bot_token: 'tok-secret-1',
        ilink_bot_id: 'bot_42',
        ilink_user_id: 'wx_user_9',
        baseurl: 'https://sz.ilinkai.weixin.qq.com',
      },
      'https://ilinkai.weixin.qq.com',
    ),
    {
      status: 'confirmed',
      session: {
        token: 'tok-secret-1',
        botId: 'bot_42',
        userId: 'wx_user_9',
        baseUrl: 'https://sz.ilinkai.weixin.qq.com',
      },
    },
  );
});

test('buildBotCallRequest injects AuthorizationType, Bearer token, X-WECHAT-UIN, and base_info', () => {
  const uin = protocol.randomWechatUin(() => 0.25);
  assert.equal(Buffer.from(uin, 'base64').toString('utf8'), String(0x40000000));

  const spec = protocol.buildBotCallRequest(
    'https://ilinkai.weixin.qq.com',
    'secret-bot-token',
    'getupdates',
    { get_updates_buf: 'cursor-1' },
    uin,
  );
  assert.equal(spec.url, 'https://ilinkai.weixin.qq.com/ilink/bot/getupdates');
  assert.equal(spec.method, 'POST');
  assert.equal(spec.headers.Authorization, 'Bearer secret-bot-token');
  assert.equal(spec.headers.AuthorizationType, 'ilink_bot_token');
  assert.equal(spec.headers['X-WECHAT-UIN'], uin);
  assert.deepEqual(JSON.parse(spec.body), {
    get_updates_buf: 'cursor-1',
    base_info: { channel_version: '0.1.0' },
  });
});

test('decodeGetUpdatesResponse advances cursor, extracts text/voice items, skips non-user messages, and catches -14', () => {
  const batch = protocol.decodeGetUpdatesResponse(
    {
      ret: 0,
      get_updates_buf: 'cursor-2',
      msgs: [
        {
          message_type: 2,
          message_id: 'self-echo',
          from_user_id: 'bot',
          context_token: 'ctx-0',
          item_list: [{ type: 1, text_item: { text: 'ignored outbound' } }],
        },
        {
          message_type: 1,
          message_id: 9001,
          from_user_id: 'wx_alice',
          context_token: 'ctx-alice-1',
          item_list: [
            { type: 1, text_item: { text: 'Hello' } },
            { type: 3, voice_item: { text: 'from voice' } },
          ],
        },
        {
          message_type: 1,
          message_id: 'empty-1',
          from_user_id: 'wx_bob',
          context_token: 'ctx-bob',
          item_list: [],
        },
      ],
    },
    'cursor-1',
  );
  assert.equal(batch.nextCursor, 'cursor-2');
  assert.equal(batch.messages.length, 1);
  assert.deepEqual(batch.messages[0], {
    conversationId: 'wx_alice',
    senderId: 'wx_alice',
    externalMessageId: '9001',
    text: 'Hello\nfrom voice',
    hasAttachments: true,
    replyTarget: {
      kind: 'wechat_ilink',
      userId: 'wx_alice',
      contextToken: 'ctx-alice-1',
    },
  });

  // Preserves previous cursor when server omits get_updates_buf.
  const empty = protocol.decodeGetUpdatesResponse({ ret: 0, msgs: [] }, 'cursor-2');
  assert.equal(empty.nextCursor, 'cursor-2');
  assert.equal(empty.messages.length, 0);

  // Detects -14 session expiry on either errcode or ret.
  assert.throws(
    () => protocol.decodeGetUpdatesResponse({ errcode: -14 }, 'cursor-2'),
    (err) => err.kind === 'session_expired' && err.code === -14 && err.retryable === false,
  );
  assert.throws(
    () => protocol.decodeGetUpdatesResponse({ ret: -14 }, 'cursor-2'),
    (err) => err.kind === 'session_expired',
  );
});

test('splitOutboundText respects limits, prefers boundaries, and never splits UTF-16 surrogate pairs', () => {
  assert.deepEqual(protocol.splitOutboundText(''), []);
  assert.deepEqual(protocol.splitOutboundText('hello', 100), ['hello']);

  const paragraphs = `${'a'.repeat(40)}\n\n${'b'.repeat(40)}`;
  const parts = protocol.splitOutboundText(paragraphs, 50);
  assert.equal(parts.length, 2);
  assert.equal(parts.join(''), paragraphs);

  // Emoji string where naive index 16 lands inside a surrogate pair (15 + 2 = 17).
  const emojis = 'a'.repeat(15) + '🚀'.repeat(10);
  const emojiChunks = protocol.splitOutboundText(emojis, 16);
  assert.equal(emojiChunks.join(''), emojis);
  for (const chunk of emojiChunks) {
    assert.ok(chunk.length <= 16);
    const last = chunk.charCodeAt(chunk.length - 1);
    assert.ok(!(last >= 0xd800 && last <= 0xdbff), 'must not end on unpaired high surrogate');
  }
});

test('Vault credential serialization roundtrip and secret redaction prevent plaintext leaks', () => {
  const session = {
    token: 'super-secret-bot-token',
    botId: 'bot_123',
    userId: 'user_456',
    baseUrl: 'https://ilinkai.weixin.qq.com',
  };
  const raw = protocol.serializeVaultCredential(session);
  assert.deepEqual(protocol.parseVaultCredential(raw), session);
  assert.equal(protocol.parseVaultCredential('not-json'), null);
  assert.equal(protocol.parseVaultCredential('{"token":""}'), null);

  const redacted = protocol.redactDiagnostic(
    'failed Authorization: Bearer tok_12345 url=https://x?qrcode=secret_qr&bot_token=bt_9 body={"context_token":"ctx_99"}',
  );
  assert.ok(!redacted.includes('tok_12345'));
  assert.ok(!redacted.includes('secret_qr'));
  assert.ok(!redacted.includes('bt_9'));
  assert.ok(!redacted.includes('ctx_99'));
});
