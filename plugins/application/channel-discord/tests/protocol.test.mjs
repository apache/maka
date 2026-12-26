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

test('validateApiBaseUrl enforces https://, rejects reserved local suffixes and % in authority', () => {
  assert.equal(protocol.validateApiBaseUrl(undefined), 'https://discord.com/api/v10');
  assert.equal(protocol.validateApiBaseUrl(''), 'https://discord.com/api/v10');
  assert.equal(
    protocol.validateApiBaseUrl('https://discord.com/api/v10///'),
    'https://discord.com/api/v10',
  );
  assert.equal(
    protocol.validateApiBaseUrl('https://proxy.example.com/discord/v10/'),
    'https://proxy.example.com/discord/v10',
  );
  assert.throws(() => protocol.validateApiBaseUrl('http://discord.com/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('http://127.0.0.1:8080/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://evil.localhost/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://router.local/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://metadata.internal/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://box.home.arpa/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://printer.lan/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://discord.com%2f.evil.com/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://user:pass@discord.com/api/v10'));
  assert.throws(() => protocol.validateApiBaseUrl('https://discord.com/api/v10?foo=bar'));
  assert.equal(
    protocol.validateApiBaseUrl('http://127.0.0.1:8080/api/v10/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:8080/api/v10',
  );
});

test('buildGatewayWsUrl enforces trusted Discord domains or strict apiBaseUrl anchor', () => {
  assert.equal(
    protocol.buildGatewayWsUrl('wss://gateway.discord.gg', 'https://discord.com/api/v10'),
    'wss://gateway.discord.gg/?v=10&encoding=json',
  );
  assert.equal(
    protocol.buildGatewayWsUrl(
      'wss://gateway-us-east1-b.discord.gg/?v=9&encoding=etf',
      'https://discord.com/api/v10',
    ),
    'wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json',
  );
  // Custom apiBaseUrl allows exact same host & port
  assert.equal(
    protocol.buildGatewayWsUrl(
      'wss://proxy.example.com:8443/gw',
      'https://proxy.example.com:8443/api/v10',
    ),
    'wss://proxy.example.com:8443/gw?v=10&encoding=json',
  );
  // Reject cross-origin attacker host and non-default port on Discord domain
  assert.throws(() =>
    protocol.buildGatewayWsUrl('wss://attacker.example.com/gw', 'https://discord.com/api/v10'),
  );
  assert.throws(() =>
    protocol.buildGatewayWsUrl('wss://gateway.discord.gg:8443/', 'https://discord.com/api/v10'),
  );
  assert.throws(() =>
    protocol.buildGatewayWsUrl(
      'wss://proxy.example.com:9443/gw',
      'https://proxy.example.com:8443/api/v10',
    ),
  );
  assert.throws(() =>
    protocol.buildGatewayWsUrl('ws://gateway.discord.gg', 'https://discord.com/api/v10'),
  );
  assert.equal(
    protocol.buildGatewayWsUrl('ws://127.0.0.1:9000/gw', 'http://127.0.0.1:9000/api/v10', {
      allowLoopbackWs: true,
    }),
    'ws://127.0.0.1:9000/gw?v=10&encoding=json',
  );
});

test('validateBotToken and serializeCredential trim, strip Bot prefix, and reject invalid tokens', () => {
  assert.equal(
    protocol.validateBotToken('  MTAx.GhIjKl.secret_token_value  '),
    'MTAx.GhIjKl.secret_token_value',
  );
  assert.equal(
    protocol.serializeCredential('Bot MTAx.GhIjKl.secret_token_value'),
    'MTAx.GhIjKl.secret_token_value',
  );
  assert.throws(() => protocol.validateBotToken(''));
  assert.throws(() => protocol.validateBotToken('   '));
  assert.throws(() => protocol.validateBotToken('token with spaces'));
  assert.throws(() => protocol.validateBotToken('token\nnewline'));
});

test('intentsForChatScope avoids privileged MESSAGE_CONTENT intent in both dm and dm_and_mentions', () => {
  assert.equal(protocol.intentsForChatScope('dm'), 1 << 12);
  assert.equal(protocol.intentsForChatScope('dm_and_mentions'), (1 << 0) | (1 << 9) | (1 << 12));
});

test('parseMessageCreate filters bot/self loops, enforces chatScope, and strips leading mentions', () => {
  assert.deepEqual(
    protocol.parseMessageCreate(
      {
        id: '1001',
        channel_id: 'dm-1',
        content: 'hello from bot',
        author: { id: 'other-bot', bot: true },
      },
      { botUserId: 'bot-999', chatScope: 'dm' },
    ),
    { kind: 'ignored', reason: 'bot_author' },
  );
  assert.deepEqual(
    protocol.parseMessageCreate(
      {
        id: '1002',
        channel_id: 'dm-1',
        content: 'echo self',
        author: { id: 'bot-999' },
      },
      { botUserId: 'bot-999', chatScope: 'dm' },
    ),
    { kind: 'ignored', reason: 'self_author' },
  );
  const dmParsed = protocol.parseMessageCreate(
    {
      id: '1003',
      channel_id: 'dm-42',
      content: '  hello maka  ',
      author: { id: 'user-7', bot: false },
    },
    { botUserId: 'bot-999', chatScope: 'dm' },
  );
  assert.equal(dmParsed.kind, 'message');
  assert.deepEqual(dmParsed.message, {
    conversationId: 'dm-42',
    senderId: 'user-7',
    externalMessageId: '1003',
    text: 'hello maka',
    replyTarget: { channelId: 'dm-42', guildId: null, messageId: '1003' },
  });
  assert.deepEqual(
    protocol.parseMessageCreate(
      {
        id: '1004',
        channel_id: 'ch-10',
        guild_id: 'guild-1',
        content: '<@bot-999> hi',
        author: { id: 'user-7' },
        mentions: [{ id: 'bot-999' }],
      },
      { botUserId: 'bot-999', chatScope: 'dm' },
    ),
    { kind: 'ignored', reason: 'guild_not_enabled' },
  );
  assert.deepEqual(
    protocol.parseMessageCreate(
      {
        id: '1005',
        channel_id: 'ch-10',
        guild_id: 'guild-1',
        content: 'general chatter',
        author: { id: 'user-7' },
        mentions: [{ id: 'other-user' }],
      },
      { botUserId: 'bot-999', chatScope: 'dm_and_mentions' },
    ),
    { kind: 'ignored', reason: 'not_mentioned' },
  );
  const guildParsed = protocol.parseMessageCreate(
    {
      id: '1006',
      channel_id: 'ch-10',
      guild_id: 'guild-1',
      content: '  <@!bot-999>   <@bot-999> summarize today  ',
      author: { id: 'user-7' },
      mentions: [{ id: 'bot-999' }],
    },
    { botUserId: 'bot-999', chatScope: 'dm_and_mentions' },
  );
  assert.equal(guildParsed.kind, 'message');
  assert.deepEqual(guildParsed.message, {
    conversationId: 'ch-10',
    senderId: 'user-7',
    externalMessageId: '1006',
    text: 'summarize today',
    replyTarget: { channelId: 'ch-10', guildId: 'guild-1', messageId: '1006' },
  });
});

test('splitDiscordText enforces 2000-char limit, skips leading tabs, and preserves UTF-16 surrogate pairs', () => {
  assert.deepEqual(protocol.splitDiscordText('   '), []);
  assert.deepEqual(protocol.splitDiscordText('short text'), ['short text']);

  const tabChunks = protocol.splitDiscordText(`${'a'.repeat(12)}\t\t${'b'.repeat(12)}`, 16);
  assert.deepEqual(tabChunks, ['a'.repeat(12), 'b'.repeat(12)]);

  const emoji = '\u{1F680}';
  const boundaryText = 'x'.repeat(1999) + emoji + 'tail';
  const chunks = protocol.splitDiscordText(boundaryText, 2000);
  assert.equal(chunks.length, 2);
  assert.equal(chunks[0].length, 1999);
  assert.equal(chunks[1], `${emoji}tail`);
});

test('parseRetryAfterMs handles float seconds, retry_after_ms, and headers', () => {
  assert.equal(protocol.parseRetryAfterMs({}, JSON.stringify({ retry_after: 1.5 })), 1500);
  assert.equal(protocol.parseRetryAfterMs({}, JSON.stringify({ retry_after: 0.25 })), 250);
  assert.equal(protocol.parseRetryAfterMs({}, JSON.stringify({ retry_after_ms: 850 })), 850);
  assert.equal(protocol.parseRetryAfterMs({ 'Retry-After': '2.4' }, ''), 2400);
  assert.equal(protocol.parseRetryAfterMs({ 'X-RateLimit-Reset-After': '0.5' }, 'bad'), 500);
  assert.equal(protocol.parseRetryAfterMs({}, JSON.stringify({ retry_after: 999 })), 60_000);
});

test('redactDiagnostic strips Bot tokens and control characters', () => {
  const token = ['MTAxMjM0NTY3ODkwMTIzNDU2Nw', 'GhIjKl', 'abcdefghijklmnopqrstuvwxyz123456'].join(
    '.',
  );
  const redacted = protocol.redactDiagnostic(`Auth failed with Bot ${token}\r\nraw=${token}`, [
    token,
  ]);
  assert.ok(!redacted.includes(token));
  assert.ok(!/[\r\n]/.test(redacted));
  assert.ok(redacted.includes('[redacted]'));
});

test('fatal Gateway close codes 4004 and 4014 are recognized with readable diagnostics', () => {
  assert.equal(protocol.isFatalGatewayCloseCode(4004), true);
  assert.equal(protocol.isFatalGatewayCloseCode(4014), true);
  assert.equal(protocol.isFatalGatewayCloseCode(1006), false);
  assert.match(protocol.describeFatalGatewayCloseCode(4004), /4004.*Authentication failed/i);
  assert.match(protocol.describeFatalGatewayCloseCode(4014), /4014.*Disallowed intent/i);
});

test('buildAddReactionRequest and buildRemoveOwnReactionRequest target %F0%9F%91%80/@me', () => {
  const target = { channelId: '123456', guildId: null, messageId: '987654' };
  const add = protocol.buildAddReactionRequest('https://discord.com/api/v10', 'tok', target);
  assert.equal(add.method, 'PUT');
  assert.equal(
    add.url,
    'https://discord.com/api/v10/channels/123456/messages/987654/reactions/%F0%9F%91%80/@me',
  );
  const del = protocol.buildRemoveOwnReactionRequest('https://discord.com/api/v10', 'tok', target);
  assert.equal(del.method, 'DELETE');
  assert.equal(del.url, add.url);
  assert.equal(
    protocol.buildAddReactionRequest('https://discord.com/api/v10', 'tok', {
      channelId: '123456',
      guildId: null,
      messageId: null,
    }),
    null,
  );
});
