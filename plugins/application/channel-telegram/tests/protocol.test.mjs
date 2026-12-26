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

test('normalizeTelegramApiBaseUrl enforces HTTPS public domains and blocks SSRF/unsafe schemes', () => {
  assert.equal(protocol.normalizeTelegramApiBaseUrl(), 'https://api.telegram.org');
  assert.equal(protocol.normalizeTelegramApiBaseUrl(''), 'https://api.telegram.org');
  assert.equal(
    protocol.normalizeTelegramApiBaseUrl('https://api.telegram.org:443/'),
    'https://api.telegram.org',
  );
  assert.equal(
    protocol.normalizeTelegramApiBaseUrl('https://tg-proxy.example.com:8443/botapi/'),
    'https://tg-proxy.example.com:8443/botapi',
  );

  const rejected = [
    'http://api.telegram.org',
    'file:///etc/passwd',
    'ftp://api.telegram.org',
    'javascript:alert(1)',
    'https://127.0.0.1',
    'https://localhost',
    'https://[::1]',
    'https://169.254.169.254',
    'https://10.0.0.1',
    'https://192.168.1.5',
    'https://2130706433',
    'https://metadata.google.internal',
    'https://bot.local',
    'https://service.lan',
    'https://proxy.example.com:22',
    'https://user:pass@api.telegram.org',
    'https://api.telegram.org?foo=bar',
    'https://api.telegram.org#frag',
    'https://api.telegram.org/a/../b',
    'https://api.telegram.org/bot',
    'https://api.telegram.org/bot/',
    ['https://api.telegram.org/bot123456', 'AAH_valid_TestToken_123456'].join(':'),
    'https://tg-proxy.example.com/prefix/bot123',
    'https://tg-proxy.example.com/bad:colon',
    'https://api.telegram.org/\r\n',
  ];
  for (const url of rejected) {
    assert.throws(
      () => protocol.normalizeTelegramApiBaseUrl(url),
      (err) => err?.kind === 'invalid_endpoint',
      `expected invalid_endpoint for ${url}`,
    );
  }

  assert.equal(
    protocol.normalizeTelegramApiBaseUrl('http://127.0.0.1:18080/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:18080',
  );
});

test('normalizeTelegramBotToken validates format without echoing secrets on error', () => {
  const valid = ['123456789', 'AAH_valid-Token_1234567890'].join(':');
  assert.equal(protocol.normalizeTelegramBotToken(`  ${valid}  `), valid);

  const secretLike = 'bad-secret-value-xyz';
  assert.throws(
    () => protocol.normalizeTelegramBotToken(secretLike),
    (err) => err?.kind === 'invalid_token' && !String(err.message).includes(secretLike),
  );
  assert.throws(() => protocol.normalizeTelegramBotToken(''), /invalid/i);
  assert.throws(() => protocol.normalizeTelegramBotToken('12345:short'), /invalid/i);
});

test('redactDiagnostic strips /bot<token>, short and long bare Telegram tokens, and secrets', () => {
  const token = ['987654321', 'AAH_superSecretTokenValue987654321'].join(':');
  const shortIdToken = ['42', 'AAH_shortBotIdSecretToken9999'].join(':');
  const raw = `POST https://api.telegram.org/bot${token}/getUpdates?offset=5 failed ${shortIdToken} token=${token} {"bot_token":"${token}"}`;
  const clean = protocol.redactDiagnostic(raw);
  assert.ok(!clean.includes(token), 'token must never survive redaction');
  assert.ok(!clean.includes(shortIdToken), 'short bot id token must also be redacted');
  assert.ok(clean.includes('/bot[redacted]/getUpdates'));
  assert.ok(clean.includes('offset=[redacted]'));
  assert.ok(clean.includes('"bot_token":"[redacted]"'));
});

test('splitOutboundText respects 4096-char ceiling, prefers boundaries, and never splits surrogate pairs', () => {
  // Exact 4096-char string stays intact.
  const exact = 'a'.repeat(4096);
  assert.deepEqual(protocol.splitOutboundText(exact), [exact]);

  // Paragraph boundary preference.
  const para1 = 'p'.repeat(2500);
  const para2 = 'q'.repeat(2500);
  const chunks = protocol.splitOutboundText(`${para1}\n\n${para2}`);
  assert.equal(chunks.length, 2);
  assert.equal(chunks[0], `${para1}\n\n`);
  assert.equal(chunks[1], para2);

  // Surrogate pair right across the 4096 boundary: 4095 'x' + '😀' (2 UTF-16 code units) + 'y'.
  const emoji = '😀';
  assert.equal(emoji.length, 2);
  const tricky = 'x'.repeat(4095) + emoji + 'y'.repeat(100);
  const emojiChunks = protocol.splitOutboundText(tricky);
  assert.equal(emojiChunks.length, 2);
  assert.equal(emojiChunks[0].length, 4095);
  assert.ok(emojiChunks[1].startsWith(emoji));
  for (const chunk of emojiChunks) {
    assert.ok(chunk.length <= 4096);
    // Verify no lone high or low surrogates exist in any chunk.
    for (let i = 0; i < chunk.length; i += 1) {
      const code = chunk.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff) {
        const next = chunk.charCodeAt(i + 1);
        assert.ok(next >= 0xdc00 && next <= 0xdfff, 'lone high surrogate detected');
        i += 1;
      } else {
        assert.ok(code < 0xdc00 || code > 0xdfff, 'lone low surrogate detected');
      }
    }
  }
  assert.equal(emojiChunks.join(''), tricky);

  // Whitespace-only input returns empty chunks.
  assert.deepEqual(protocol.splitOutboundText('   \n\t  '), []);
});

test('decodeTelegramApiResponse parses 429 retry_after, 401 unauthorized, 409 conflict, and 5xx', () => {
  const ok = protocol.decodeTelegramApiResponse(
    200,
    JSON.stringify({ ok: true, result: { id: 42, username: 'maka_bot', first_name: 'Maka' } }),
  );
  assert.deepEqual(protocol.decodeGetMeResponse(ok), {
    botId: '42',
    username: 'maka_bot',
    firstName: 'Maka',
  });

  assert.throws(
    () =>
      protocol.decodeTelegramApiResponse(
        429,
        JSON.stringify({
          ok: false,
          error_code: 429,
          description: 'Too Many Requests: retry after 7',
          parameters: { retry_after: 7 },
        }),
      ),
    (err) => err?.kind === 'rate_limited' && err.retryable === true && err.retryAfterSeconds === 7,
  );

  // Header fallback when parameters.retry_after absent.
  assert.throws(
    () =>
      protocol.decodeTelegramApiResponse(429, 'rate limited', {
        'Retry-After': '12',
      }),
    (err) => err?.kind === 'rate_limited' && err.retryAfterSeconds === 12,
  );

  assert.throws(
    () =>
      protocol.decodeTelegramApiResponse(
        401,
        JSON.stringify({ ok: false, error_code: 401, description: 'Unauthorized' }),
      ),
    (err) => err?.kind === 'unauthorized' && err.retryable === false,
  );

  assert.throws(
    () =>
      protocol.decodeTelegramApiResponse(
        409,
        JSON.stringify({ ok: false, error_code: 409, description: 'Conflict' }),
      ),
    (err) => err?.kind === 'conflict' && err.retryable === true,
  );

  assert.throws(
    () => protocol.decodeTelegramApiResponse(503, 'Service Unavailable'),
    (err) => err?.kind === 'http_error' && err.retryable === true,
  );
});

test('decodeGetUpdatesResponse enforces chatScope, idempotent externalMessageId, and non-empty replyTarget', () => {
  const updates = [
    {
      update_id: 100,
      message: {
        message_id: 10,
        from: { id: 1001, is_bot: false, first_name: 'Alice' },
        chat: { id: 1001, type: 'private' },
        text: 'Hello DM',
      },
    },
    {
      update_id: 101,
      message: {
        message_id: 11,
        from: { id: 1002, is_bot: false, first_name: 'Bob' },
        chat: { id: -100555, type: 'supergroup' },
        text: '@MakaBot check status',
        entities: [{ type: 'mention', offset: 0, length: 8 }],
      },
    },
    {
      update_id: 102,
      message: {
        message_id: 12,
        from: { id: 1003, is_bot: false, first_name: 'Carol' },
        chat: { id: -100555, type: 'supergroup' },
        text: 'Random chatter without mention',
      },
    },
    {
      update_id: 103,
      message: {
        message_id: 13,
        message_thread_id: 77,
        is_topic_message: true,
        from: { id: 1004, is_bot: false, first_name: 'Dave' },
        chat: { id: -100999, type: 'supergroup' },
        reply_to_message: { message_id: 5, from: { id: 999, is_bot: true } },
        photo: [{ file_id: 'abc' }],
      },
    },
    {
      update_id: 104,
      message: {
        message_id: 14,
        from: { id: 999, is_bot: true },
        chat: { id: 1001, type: 'private' },
        text: 'Bot echo ignored',
      },
    },
  ];

  // Default private scope ignores all group messages while advancing offset past them.
  const privateBatch = protocol.decodeGetUpdatesResponse(updates, {
    chatScope: 'private',
    botId: '999',
    botUsername: 'makabot',
    previousOffset: null,
  });
  assert.equal(privateBatch.nextOffset, 105);
  assert.equal(privateBatch.messages.length, 1);
  assert.deepEqual(privateBatch.messages[0], {
    updateId: 100,
    conversationId: '1001',
    senderId: '1001',
    externalMessageId: 'u100:m10',
    text: 'Hello DM',
    hasAttachments: false,
    replyTarget: { kind: 'telegram', chatId: '1001', chatType: 'private', messageId: 10 },
  });

  // private_and_mentions admits DM, @mention in group, and reply-to-bot in forum topic.
  const mentionBatch = protocol.decodeGetUpdatesResponse(updates, {
    chatScope: 'private_and_mentions',
    botId: '999',
    botUsername: 'makabot',
    previousOffset: null,
  });
  assert.equal(mentionBatch.nextOffset, 105);
  assert.equal(mentionBatch.messages.length, 3);
  assert.equal(mentionBatch.messages[1].text, 'check status');
  assert.deepEqual(mentionBatch.messages[1].replyTarget, {
    kind: 'telegram',
    chatId: '-100555',
    chatType: 'supergroup',
    messageId: 11,
    replyToMessageId: 11,
  });
  assert.equal(mentionBatch.messages[2].conversationId, '-100999:topic:77');
  assert.equal(mentionBatch.messages[2].text, '');
  assert.deepEqual(mentionBatch.messages[2].media, [
    {
      fileId: 'abc',
      name: 'photo_13.jpg',
      mimeType: 'image/jpeg',
      kind: 'image',
    },
  ]);
  assert.deepEqual(mentionBatch.messages[2].replyTarget, {
    kind: 'telegram',
    chatId: '-100999',
    chatType: 'supergroup',
    messageId: 13,
    replyToMessageId: 13,
    messageThreadId: 77,
  });
});

test('decodeGetUpdatesResponse selects entities vs caption_entities strictly by text source', () => {
  const updates = [
    {
      update_id: 200,
      message: {
        message_id: 20,
        from: { id: 1001, is_bot: false },
        chat: { id: -100777, type: 'supergroup' },
        caption: '@MakaBot inspect photo',
        caption_entities: [{ type: 'mention', offset: 0, length: 8 }],
        photo: [{ file_id: 'p1' }],
      },
    },
    {
      update_id: 201,
      message: {
        message_id: 21,
        from: { id: 1002, is_bot: false },
        chat: { id: -100777, type: 'supergroup' },
        text: 'unrelated text without mention',
        entities: [],
        caption_entities: [{ type: 'mention', offset: 0, length: 8 }],
      },
    },
  ];
  const batch = protocol.decodeGetUpdatesResponse(updates, {
    chatScope: 'private_and_mentions',
    botId: '999',
    botUsername: 'makabot',
    previousOffset: null,
  });
  assert.equal(batch.messages.length, 1);
  assert.equal(batch.messages[0].externalMessageId, 'u200:m20');
  assert.equal(batch.messages[0].text, 'inspect photo');
});

test('decodeGetUpdatesResponse omits replyTarget.messageThreadId unless is_topic_message is true', () => {
  const updates = [
    {
      update_id: 300,
      message: {
        message_id: 30,
        message_thread_id: 1,
        from: { id: 1001, is_bot: false },
        chat: { id: -100888, type: 'supergroup' },
        text: '@MakaBot general topic ping',
        entities: [{ type: 'mention', offset: 0, length: 8 }],
      },
    },
    {
      update_id: 301,
      message: {
        message_id: 31,
        message_thread_id: 2,
        is_topic_message: false,
        from: { id: 1002, is_bot: false },
        chat: { id: -100888, type: 'supergroup' },
        text: '@MakaBot non-forum reply thread',
        entities: [{ type: 'mention', offset: 0, length: 8 }],
      },
    },
    {
      update_id: 302,
      message: {
        message_id: 32,
        message_thread_id: 77,
        is_topic_message: true,
        from: { id: 1003, is_bot: false },
        chat: { id: -100999, type: 'supergroup' },
        text: '@MakaBot forum topic ping',
        entities: [{ type: 'mention', offset: 0, length: 8 }],
      },
    },
  ];
  const batch = protocol.decodeGetUpdatesResponse(updates, {
    chatScope: 'private_and_mentions',
    botId: '999',
    botUsername: 'makabot',
    previousOffset: null,
  });
  assert.equal(batch.messages.length, 3);
  assert.equal(batch.messages[0].conversationId, '-100888');
  assert.equal(batch.messages[0].replyTarget.messageThreadId, undefined);
  assert.equal(batch.messages[1].conversationId, '-100888');
  assert.equal(batch.messages[1].replyTarget.messageThreadId, undefined);
  assert.equal(batch.messages[2].conversationId, '-100999:topic:77');
  assert.equal(batch.messages[2].replyTarget.messageThreadId, 77);
});

test('buildSendMessageBody uses plain text by default without parse_mode', () => {
  const body = protocol.buildSendMessageBody(
    { kind: 'telegram', chatId: '-100555', replyToMessageId: 11, messageThreadId: 77 },
    'Markdown chars _*[]()~>#+-=|{}.!',
  );
  assert.equal(body.chat_id, '-100555');
  assert.equal(body.reply_to_message_id, 11);
  assert.equal(body.allow_sending_without_reply, true);
  assert.equal(body.message_thread_id, 77);
  assert.equal('parse_mode' in body, false);
});

test('buildSetMessageReactionBody encodes 👀 add and [] clear payloads', () => {
  const target = protocol.parseReplyTarget({
    kind: 'telegram',
    chatId: '1001',
    chatType: 'private',
    messageId: 42,
  });
  assert.deepEqual(
    protocol.buildSetMessageReactionBody(target, 42, protocol.TELEGRAM_ACK_REACTION_EMOJI),
    {
      chat_id: '1001',
      message_id: 42,
      reaction: [{ type: 'emoji', emoji: '👀' }],
    },
  );
  assert.deepEqual(protocol.buildSetMessageReactionBody(target, 42, null), {
    chat_id: '1001',
    message_id: 42,
    reaction: [],
  });
});
