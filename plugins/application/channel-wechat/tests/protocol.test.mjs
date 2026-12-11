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

test('redactDiagnostic scrubs camelCase keys, escaped JSON, bare k=v, and URL queries', () => {
  const raw =
    'error sending request for url (https://ilinkai.weixin.qq.com/ilink/bot/get_qrcode_status?qrcode=RAW_QR_SECRET_1&other=RAW_Q2): ' +
    'token=BARE_TOK_1 qrcode=BARE_QR_2 secret=BARE_SEC_3 ' +
    '{"botToken":"CAMEL_BT","contextToken":"CAMEL_CT","qrToken":"CAMEL_QT","accessToken":"CAMEL_AT","access_token":"SNAKE_AT"} ' +
    '{\\"botToken\\":\\"ESC_BT\\",\\"context_token\\":\\"ESC_CT\\"} ' +
    '{\\\\"accessToken\\\\":\\\\"DBL_ESC_AT\\\\"}';

  const redacted = protocol.redactDiagnostic(raw, 2000);
  for (const leak of [
    'RAW_QR_SECRET_1',
    'RAW_Q2',
    'BARE_TOK_1',
    'BARE_QR_2',
    'BARE_SEC_3',
    'CAMEL_BT',
    'CAMEL_CT',
    'CAMEL_QT',
    'CAMEL_AT',
    'SNAKE_AT',
    'ESC_BT',
    'ESC_CT',
    'DBL_ESC_AT',
  ]) {
    assert.ok(!redacted.includes(leak), `diagnostic leaked ${leak}: ${redacted}`);
  }
});

test('parseHttpUrl, normalizeIlinkBaseUrl, and validateDiscoveredBaseUrl block SSRF, backslash confusion, non-canonical IPv4, and non-weixin domains', () => {
  assert.equal(
    protocol.normalizeIlinkBaseUrl('https://ilinkai.weixin.qq.com:443/'),
    'https://ilinkai.weixin.qq.com',
  );

  const badUrls = [
    'https://evil.com\\.weixin.qq.com',
    'https://127.0.0.1\\.weixin.qq.com',
    'https://127.1',
    'https://2130706433',
    'https://0x7f000001',
    'https://0177.0.0.1',
    'https://evil.com%2f.weixin.qq.com',
    'https://ilinkai.weixin.qq.com .evil.com',
    'https://ilinkai.weixin.qq.com\t.evil.com',
    'https://user@ilinkai.weixin.qq.com',
    'https://evil.example.com',
    'https://ilinkai.weixin.qq.com:8443',
    'https://[::ffff:127.0.0.1]',
    'https://ilinkai.weixin.qq.com?foo=bar',
  ];

  for (const url of badUrls) {
    assert.throws(
      () => protocol.normalizeIlinkBaseUrl(url),
      (err) => err.kind === 'invalid_endpoint',
      `normalizeIlinkBaseUrl should reject ${url}`,
    );
    assert.throws(
      () => protocol.validateDiscoveredBaseUrl(url, 'https://ilinkai.weixin.qq.com'),
      (err) => err.kind === 'invalid_endpoint',
      `validateDiscoveredBaseUrl should reject ${url}`,
    );
  }

  // Even when allowLoopbackHttp is enabled for tests, foreign domains and mismatched loopback origins remain blocked.
  assert.throws(
    () => protocol.normalizeIlinkBaseUrl('https://evil.example.com', { allowLoopbackHttp: true }),
    (err) => err.kind === 'invalid_endpoint',
  );
  assert.throws(
    () =>
      protocol.validateDiscoveredBaseUrl('http://127.0.0.1:9999', 'http://127.0.0.1:18080', {
        allowLoopbackHttp: true,
      }),
    (err) => err.kind === 'invalid_endpoint',
  );
});

test('decodeGetUpdatesResponse handles attachment-only messages, skips whitespace/empty text items, and safely truncates >64KiB UTF-8', () => {
  const longEmoji = '🚀'.repeat(17_000); // 68,000 UTF-8 bytes
  const batch = protocol.decodeGetUpdatesResponse(
    {
      ret: 0,
      get_updates_buf: 'cursor-safe',
      msgs: [
        {
          message_type: 1,
          message_id: 'empty-text-item',
          from_user_id: 'wx_u1',
          context_token: 'ctx-1',
          item_list: [
            { type: 1, text_item: { text: '' } },
            { type: 1, text_item: {} },
          ],
        },
        {
          message_type: 1,
          message_id: 'whitespace-only',
          from_user_id: 'wx_u1',
          context_token: 'ctx-1',
          item_list: [{ type: 1, text_item: { text: '   \n\t  ' } }],
        },
        {
          message_type: 1,
          message_id: 'image-only',
          from_user_id: 'wx_u2',
          context_token: 'ctx-2',
          item_list: [{ type: 2, image_item: { url: 'ignored' } }],
        },
        {
          message_type: 1,
          message_id: 'ws-plus-attachment',
          from_user_id: 'wx_u2',
          context_token: 'ctx-2',
          item_list: [
            { type: 1, text_item: { text: '   ' } },
            { type: 3, voice_item: { text: '' } },
          ],
        },
        {
          message_type: 1,
          message_id: 'oversized-utf8',
          from_user_id: 'wx_u3',
          context_token: 'ctx-3',
          item_list: [{ type: 1, text_item: { text: longEmoji } }],
        },
      ],
    },
    'cursor-prev',
  );

  assert.equal(batch.nextCursor, 'cursor-safe');
  assert.equal(batch.messages.length, 3);
  assert.equal(batch.messages[0].externalMessageId, 'image-only');
  assert.equal(batch.messages[0].text, '[attachment]');
  assert.equal(batch.messages[0].hasAttachments, true);

  assert.equal(batch.messages[1].externalMessageId, 'ws-plus-attachment');
  assert.equal(batch.messages[1].text, '[attachment]');

  assert.equal(batch.messages[2].externalMessageId, 'oversized-utf8');
  const utf8Bytes = Buffer.byteLength(batch.messages[2].text, 'utf8');
  assert.ok(utf8Bytes <= 65536, `expected <= 65536 bytes, got ${utf8Bytes}`);
  assert.equal(utf8Bytes, 65536);
  const lastUnit = batch.messages[2].text.charCodeAt(batch.messages[2].text.length - 1);
  assert.ok(!(lastUnit >= 0xd800 && lastUnit <= 0xdbff), 'must not split UTF-16 surrogate pair');

  // Verify boundary with 3-byte CJK + 4-byte emoji right across byte cap.
  const truncated = protocol.truncateUtf8Safe('你🚀好', 6);
  assert.equal(truncated, '你');
  assert.equal(Buffer.byteLength(truncated, 'utf8'), 3);
});

test('decodeQrCodeResponse accepts valid HTTPS URL or PNG data URI and rejects unsafe schemes or bare base64', () => {
  const png = protocol.decodeQrCodeResponse({
    ret: 0,
    qrcode: 'tok-png',
    qrcode_img_content: 'data:image/png;base64,iVBORw0KGgo=',
  });
  assert.equal(png.qrContent, 'data:image/png;base64,iVBORw0KGgo=');

  const httpsWithQuery = protocol.decodeQrCodeResponse({
    ret: 0,
    qrcode: 'tok-url',
    qrcode_img_content: 'https://liteapp.weixin.qq.com/q/7GiQu1?qrcode=abc%2B1',
  });
  assert.equal(httpsWithQuery.qrContent, 'https://liteapp.weixin.qq.com/q/7GiQu1?qrcode=abc%2B1');

  for (const invalidContent of [
    'http://login.weixin.qq.com/l/insecure',
    'javascript:alert(1)',
    'data:image/svg+xml;base64,PHN2Zz4=',
    'data:image/png;base64,',
    'iVBORw0KGgoAAAANSUhEUg==',
    'https://evil.com\\.weixin.qq.com/qr',
    'https://user@login.weixin.qq.com/qr',
  ]) {
    assert.throws(
      () =>
        protocol.decodeQrCodeResponse({
          ret: 0,
          qrcode: 'tok-bad',
          qrcode_img_content: invalidContent,
        }),
      (err) => err.kind === 'protocol',
      `decodeQrCodeResponse should reject ${invalidContent}`,
    );
  }
});

test('decodeGetUpdatesResponse skips malformed or over-limit entries without aborting batch while keeping envelope checks strict', () => {
  const oversizedUser = '你'.repeat(200); // 600 UTF-8 bytes (> 512 limit)
  const oversizedContext = 'c'.repeat(65_600); // serialized replyTarget > 64 KiB
  const batch = protocol.decodeGetUpdatesResponse(
    {
      ret: 0,
      get_updates_buf: 'cursor-after-poison',
      msgs: [
        'not-an-object',
        { message_type: 1, message_id: 'no-items', from_user_id: 'u1', context_token: 'c1' },
        {
          message_type: 1,
          message_id: 'no-user',
          context_token: 'c1',
          item_list: [{ type: 1, text_item: { text: 'hi' } }],
        },
        {
          message_type: 1,
          message_id: 'no-context',
          from_user_id: 'u1',
          item_list: [{ type: 1, text_item: { text: 'hi' } }],
        },
        {
          message_type: 1,
          from_user_id: 'u1',
          context_token: 'c1',
          item_list: [{ type: 1, text_item: { text: 'missing msg id' } }],
        },
        {
          message_type: 1,
          message_id: 'utf8-over-512',
          from_user_id: oversizedUser,
          context_token: 'c1',
          item_list: [{ type: 1, text_item: { text: 'too long user' } }],
        },
        {
          message_type: 1,
          message_id: 'ctrl-user',
          from_user_id: 'wx_user\u0007',
          context_token: 'c1',
          item_list: [{ type: 1, text_item: { text: 'c0 control char' } }],
        },
        {
          message_type: 1,
          message_id: 'c1-ctrl-id\u0085',
          from_user_id: 'wx_user',
          context_token: 'c1',
          item_list: [{ type: 1, text_item: { text: 'c1 control char' } }],
        },
        {
          message_type: 1,
          message_id: 'huge-reply-target',
          from_user_id: 'wx_user',
          context_token: oversizedContext,
          item_list: [{ type: 1, text_item: { text: 'oversized target' } }],
        },
        {
          message_type: 1,
          message_id: 'good-sibling',
          from_user_id: 'wx_good',
          context_token: 'ctx-good',
          item_list: [{ type: 1, text_item: { text: 'still delivered' } }],
        },
      ],
    },
    'cursor-before',
  );

  assert.equal(batch.nextCursor, 'cursor-after-poison');
  assert.equal(batch.skippedCount, 9);
  assert.equal(batch.messages.length, 1);
  assert.equal(batch.messages[0].externalMessageId, 'good-sibling');
  assert.equal(batch.messages[0].text, 'still delivered');

  assert.throws(
    () => protocol.decodeGetUpdatesResponse({ ret: 0, msgs: 'not-an-array' }, 'cur'),
    (err) => err.kind === 'protocol',
  );
  assert.throws(
    () => protocol.decodeGetUpdatesResponse({ ret: 0, get_updates_buf: 123, msgs: [] }, 'cur'),
    (err) => err.kind === 'protocol',
  );
});

test('parseIlinkJson preserves exact 64-bit integer message_id values without corrupting strings or syntax errors', () => {
  const rawBody = `{
    "ret": 0,
    "get_updates_buf": "cur-64",
    "msgs": [
      {
        "message_type": 1,
        "message_id": 7441535359615655688,
        "from_user_id": "wx_user@im.wechat",
        "context_token": "ctx-1",
        "item_list": [{ "type": 1, "text_item": { "text": "literal \\"message_id\\": 7441535359615655688 stays intact" } }]
      },
      {
        "message_type": 1,
        "message_id": 7441535359615655689,
        "from_user_id": "wx_user@im.wechat",
        "context_token": "ctx-2",
        "item_list": [{ "type": 1, "text_item": { "text": "adjacent id" } }]
      },
      {
        "message_type": 1,
        "\\u006dessage_id": 18446744073709551615,
        "from_user_id": "wx_user@im.wechat",
        "context_token": "ctx-3",
        "item_list": [{ "type": 1, "text_item": { "text": "uint64 max" } }]
      },
      {
        "message_type": 1,
        "message_id": -9223372036854775808,
        "from_user_id": "wx_user@im.wechat",
        "context_token": "ctx-4",
        "item_list": [{ "type": 1, "text_item": { "text": "int64 min" } }]
      },
      {
        "message_type": 1,
        "message_id": 12.34,
        "from_user_id": "wx_user@im.wechat",
        "context_token": "ctx-5",
        "item_list": [{ "type": 1, "text_item": { "text": "float rejected" } }]
      }
    ]
  }`;

  const parsed = protocol.parseIlinkJson(rawBody);
  const batch = protocol.decodeGetUpdatesResponse(parsed, 'cur-prev');
  assert.equal(batch.skippedCount, 1);
  assert.deepEqual(
    batch.messages.map((m) => m.externalMessageId),
    ['7441535359615655688', '7441535359615655689', '18446744073709551615', '-9223372036854775808'],
  );
  assert.equal(batch.messages[0].text, 'literal "message_id": 7441535359615655688 stays intact');

  // Invalid JSON must still throw SyntaxError instead of being turned into strings.
  assert.throws(() => protocol.parseIlinkJson('{"message_id": 0123}'), SyntaxError);
  assert.throws(() => protocol.parseIlinkJson('{"message_id": 123abc}'), SyntaxError);
  assert.throws(() => protocol.parseIlinkJson('{"message_id": -}'), SyntaxError);
  assert.throws(() => protocol.parseIlinkJson('{"message_id": "unclosed'), SyntaxError);
});

test('checkSendMessageResponseCode treats -2 as non-retryable context_expired without altering getupdates code handling', () => {
  assert.deepEqual(protocol.checkSendMessageResponseCode({ ret: 0 }), { ret: 0 });

  assert.throws(
    () => protocol.checkSendMessageResponseCode({ ret: -2 }),
    (err) => err.kind === 'context_expired' && err.code === -2 && err.retryable === false,
  );
  assert.throws(
    () => protocol.checkSendMessageResponseCode({ errcode: -2 }),
    (err) => err.kind === 'context_expired' && err.code === -2 && err.retryable === false,
  );
  assert.throws(
    () => protocol.checkSendMessageResponseCode({ errcode: -14, ret: -2 }),
    (err) => err.kind === 'session_expired' && err.code === -14 && err.retryable === false,
  );
  assert.throws(
    () => protocol.checkSendMessageResponseCode({ errcode: -2, ret: -14 }),
    (err) => err.kind === 'session_expired' && err.code === -14 && err.retryable === false,
  );
  assert.throws(
    () => protocol.checkIlinkResponseCode({ errcode: -2, ret: -14 }),
    (err) => err.kind === 'session_expired' && err.code === -14 && err.retryable === false,
  );
  assert.throws(
    () => protocol.checkIlinkResponseCode({ errcode: -14, ret: 'invalid' }),
    (err) => err.kind === 'protocol',
  );
  assert.throws(
    () => protocol.checkSendMessageResponseCode({ ret: -1 }),
    (err) => err.kind === 'api_error' && err.code === -1 && err.retryable === true,
  );
  assert.throws(
    () => protocol.checkIlinkResponseCode({ ret: -2 }),
    (err) => err.kind === 'api_error' && err.code === -2 && err.retryable === true,
  );
});
