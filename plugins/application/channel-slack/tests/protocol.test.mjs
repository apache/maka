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

const proto = await loadPluginModule('protocol.ts');

const syntheticBotToken = () => ['synthetic', 'slack', 'bot', 'token'].join('-');
const syntheticAppToken = () => ['synthetic', 'slack', 'app', 'token'].join('-');

test('URL validation enforces HTTPS, blocks local/metadata hosts, and anchors Socket Mode WS host', () => {
  assert.equal(proto.normalizeSlackApiBaseUrl(''), 'https://slack.com/api');
  assert.equal(proto.normalizeSlackApiBaseUrl('https://slack.com/api///'), 'https://slack.com/api');
  assert.equal(
    proto.normalizeSlackApiBaseUrl('https://proxy.example.com/slack/api/'),
    'https://proxy.example.com/slack/api',
  );

  assert.throws(() => proto.normalizeSlackApiBaseUrl('http://slack.com/api'));
  assert.throws(() => proto.normalizeSlackApiBaseUrl('https://127.0.0.1/api'));
  assert.throws(() => proto.normalizeSlackApiBaseUrl('https://169.254.169.254/latest'));
  assert.throws(() => proto.normalizeSlackApiBaseUrl('https://service.internal/api'));
  assert.throws(() => proto.normalizeSlackApiBaseUrl('https://slack.com/api?foo=1'));
  assert.throws(() => proto.normalizeSlackApiBaseUrl('https://user:pass@slack.com/api'));

  assert.equal(
    proto.normalizeSlackApiBaseUrl('http://127.0.0.1:8080/api/', { allowLoopbackHttp: true }),
    'http://127.0.0.1:8080/api',
  );

  assert.equal(
    proto.validateSocketModeUrl(
      'wss://wss-primary.slack.com/link/?ticket=abc&app_id=A1',
      'https://slack.com/api',
    ),
    'wss://wss-primary.slack.com/link/?ticket=abc&app_id=A1',
  );
  assert.throws(() =>
    proto.validateSocketModeUrl('wss://evil.example.com/link/', 'https://slack.com/api'),
  );
  assert.throws(() =>
    proto.validateSocketModeUrl('ws://wss-primary.slack.com/link/', 'https://slack.com/api'),
  );
  assert.equal(
    proto.validateSocketModeUrl('wss://ws.proxy.example.com/link', 'https://proxy.example.com/api'),
    'wss://ws.proxy.example.com/link',
  );
  assert.throws(() =>
    proto.validateSocketModeUrl('wss://other.example.com/link', 'https://proxy.example.com/api'),
  );
  assert.equal(
    proto.validateSocketModeUrl('ws://127.0.0.1:9999/ws', 'http://127.0.0.1:9999/api', {
      allowLoopbackHttp: true,
    }),
    'ws://127.0.0.1:9999/ws',
  );
  // Even with allowLoopbackHttp enabled, a non-loopback apiBaseUrl must not redirect WS to loopback.
  assert.throws(() =>
    proto.validateSocketModeUrl('ws://127.0.0.1:9999/ws', 'https://slack.com/api', {
      allowLoopbackHttp: true,
    }),
  );
  assert.throws(() =>
    proto.validateSocketModeUrl('wss://127.0.0.1:9999/ws', 'https://slack.com/api', {
      allowLoopbackHttp: true,
    }),
  );
});

test('dual credential serialization and diagnostic redaction protect tokens and Socket Mode tickets', () => {
  const bot = syntheticBotToken();
  const app = syntheticAppToken();
  const serialized = proto.serializeSlackCredentials({ botToken: bot, appToken: app });
  assert.deepEqual(proto.parseSlackCredentials(serialized), { botToken: bot, appToken: app });
  assert.equal(proto.parseSlackCredentials('not-json'), null);
  assert.equal(proto.parseSlackCredentials(JSON.stringify({ version: 1, botToken: bot })), null);

  const prefixedBot = ['xox', 'b-', '999999-secret'].join('');
  const prefixedApp = ['xap', 'p-', '1-A123-secret'].join('');
  const rawDiag = `Failed Authorization: Bearer ${bot} with ${prefixedBot} ${prefixedApp} wss://wss.slack.com/link?ticket=secret-ticket-99&app_id=A1`;
  const redacted = proto.redactDiagnostic(rawDiag, [bot, app]);
  assert.ok(!redacted.includes(bot));
  assert.ok(!redacted.includes(prefixedBot));
  assert.ok(!redacted.includes(prefixedApp));
  assert.ok(!redacted.includes('secret-ticket-99'));
  assert.ok(redacted.includes('ticket=[REDACTED]'));
});

test('decodeSlackApiResponse classifies HTTP 429 Retry-After, fatal auth errors, and retryable errors', () => {
  assert.throws(
    () =>
      proto.decodeSlackApiResponse(429, JSON.stringify({ ok: false, error: 'ratelimited' }), {
        'Retry-After': '7',
      }),
    (err) =>
      err instanceof proto.SlackProtocolError &&
      err.kind === 'rate_limited' &&
      err.retryable === true &&
      err.retryAfterSeconds === 7,
  );

  for (const code of [
    'invalid_auth',
    'token_revoked',
    'account_inactive',
    'missing_scope',
    'not_authed',
  ]) {
    assert.throws(
      () => proto.decodeSlackApiResponse(200, JSON.stringify({ ok: false, error: code })),
      (err) =>
        err instanceof proto.SlackProtocolError &&
        err.kind === 'auth_error' &&
        err.slackError === code &&
        err.retryable === false,
    );
  }

  assert.throws(
    () => proto.decodeSlackApiResponse(503, ''),
    (err) =>
      err instanceof proto.SlackProtocolError &&
      err.kind === 'http_error' &&
      err.retryable === true,
  );
});

test('Socket Mode envelope decoding and events_api inbound filtering handle loops, subtypes, mentions, and threads', () => {
  assert.deepEqual(
    proto.decodeSocketModeEnvelope(
      JSON.stringify({
        type: 'hello',
        num_connections: 1,
        debug_info: { approximate_connection_time: 1800 },
      }),
    ),
    { kind: 'hello', numConnections: 1, approximateConnectionTimeSeconds: 1800 },
  );

  assert.deepEqual(
    proto.decodeSocketModeEnvelope(
      JSON.stringify({ type: 'disconnect', reason: 'refresh_requested' }),
    ),
    { kind: 'disconnect', reason: 'refresh_requested' },
  );

  const botUid = 'U_BOT_1';

  // DM message accepted
  const dm = proto.parseSlackEventsApiPayload(
    {
      type: 'event_callback',
      event_id: 'Ev01',
      event: {
        type: 'message',
        channel: 'D100',
        channel_type: 'im',
        user: 'U_USER_1',
        text: 'hello slack',
        ts: '1700000001.000100',
      },
    },
    'dm',
    botUid,
  );
  assert.equal(dm?.conversationId, 'D100');
  assert.equal(dm?.senderId, 'U_USER_1');
  assert.equal(dm?.text, 'hello slack');
  assert.equal(dm?.replyTarget.threadTs, undefined);

  // Bot / subtype / self-authored messages strictly ignored
  assert.equal(
    proto.parseSlackEventsApiPayload(
      {
        type: 'event_callback',
        event: {
          type: 'message',
          channel: 'D100',
          channel_type: 'im',
          user: 'U_USER_1',
          bot_id: 'B1',
          text: 'loop',
          ts: '1.1',
        },
      },
      'dm_and_mentions',
      botUid,
    ),
    null,
  );
  assert.equal(
    proto.parseSlackEventsApiPayload(
      {
        type: 'event_callback',
        event: {
          type: 'message',
          subtype: 'message_changed',
          channel: 'D100',
          channel_type: 'im',
          user: 'U_USER_1',
          text: 'edited',
          ts: '1.2',
        },
      },
      'dm_and_mentions',
      botUid,
    ),
    null,
  );
  assert.equal(
    proto.parseSlackEventsApiPayload(
      {
        type: 'event_callback',
        event: {
          type: 'message',
          channel: 'D100',
          channel_type: 'im',
          user: botUid,
          text: 'self',
          ts: '1.3',
        },
      },
      'dm_and_mentions',
      botUid,
    ),
    null,
  );

  // Top-level channel @mention and follow-up inside its thread share the same conversationId
  // so pairing approval and multi-turn session context remain continuous.
  const topLevelMention = proto.parseSlackEventsApiPayload(
    {
      type: 'event_callback',
      event_id: 'Ev02a',
      event: {
        type: 'app_mention',
        channel: 'C200',
        user: 'U_USER_2',
        text: '<@U_BOT_1> start thread',
        ts: '1700000000.000050',
      },
    },
    'dm_and_mentions',
    botUid,
  );
  assert.equal(topLevelMention?.conversationId, 'C200');
  assert.equal(topLevelMention?.replyTarget.threadTs, undefined);
  assert.equal(topLevelMention?.replyTarget.messageTs, '1700000000.000050');

  const channelMention = proto.parseSlackEventsApiPayload(
    {
      type: 'event_callback',
      event_id: 'Ev02',
      event: {
        type: 'app_mention',
        channel: 'C200',
        user: 'U_USER_2',
        text: '<@U_BOT_1>  summarize <@U_BOT_1|maka> please',
        ts: '1700000002.000200',
        thread_ts: '1700000000.000050',
      },
    },
    'dm_and_mentions',
    botUid,
  );
  assert.equal(channelMention?.conversationId, 'C200');
  assert.equal(channelMention?.text, 'summarize please');
  assert.equal(channelMention?.replyTarget.threadTs, '1700000000.000050');
  assert.equal(channelMention?.replyTarget.messageTs, '1700000002.000200');

  // Channel message without mention ignored
  assert.equal(
    proto.parseSlackEventsApiPayload(
      {
        type: 'event_callback',
        event: {
          type: 'message',
          channel: 'C200',
          channel_type: 'channel',
          user: 'U_USER_2',
          text: 'random chatter',
          ts: '1700000003.000300',
        },
      },
      'dm_and_mentions',
      botUid,
    ),
    null,
  );
});

test('splitOutboundText preserves surrogate pairs and prefers newline/word boundaries', () => {
  const emoji = '🚀';
  const text = `${'a'.repeat(18)}\n${emoji.repeat(10)} ${'b'.repeat(15)}`;
  const chunks = proto.splitOutboundText(text, 20);
  assert.ok(chunks.length >= 2);
  assert.equal(chunks.join(''), text);
  for (const chunk of chunks) {
    assert.ok(Array.from(chunk).length <= 20);
    assert.ok(!/[\uD800-\uDBFF]$/.test(chunk), 'must not split high surrogate');
    assert.ok(!/^[\uDC00-\uDFFF]/.test(chunk), 'must not start with orphan low surrogate');
  }
});

test('BoundedDedupCache evicts oldest entries past capacity', () => {
  const cache = new proto.BoundedDedupCache(2);
  cache.add('a');
  cache.add('b');
  assert.equal(cache.has('a'), true);
  cache.add('c');
  assert.equal(cache.has('a'), false);
  assert.equal(cache.has('b'), true);
  assert.equal(cache.has('c'), true);
});

test('callReactionsAdd and callReactionsRemove use eyes emoji and treat already_reacted/no_reaction as idempotent', async () => {
  const calls = [];
  const http = {
    async fetch(req) {
      const body = JSON.parse(req.body ?? '{}');
      calls.push({ url: req.url, body });
      if (req.url.endsWith('/reactions.add') && body.timestamp === '1700.0002') {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: false, error: 'already_reacted' }),
        };
      }
      if (req.url.endsWith('/reactions.remove') && body.timestamp === '1700.0002') {
        return {
          status: 200,
          ok: true,
          headers: {},
          body: JSON.stringify({ ok: false, error: 'no_reaction' }),
        };
      }
      return { status: 200, ok: true, headers: {}, body: JSON.stringify({ ok: true }) };
    },
  };
  await proto.callReactionsAdd(http, 'https://slack.com/api', 'xoxb-1', {
    channel: 'D100',
    timestamp: '1700.0001',
  });
  await proto.callReactionsAdd(http, 'https://slack.com/api', 'xoxb-1', {
    channel: 'D100',
    timestamp: '1700.0002',
  });
  await proto.callReactionsRemove(http, 'https://slack.com/api', 'xoxb-1', {
    channel: 'D100',
    timestamp: '1700.0001',
  });
  await proto.callReactionsRemove(http, 'https://slack.com/api', 'xoxb-1', {
    channel: 'D100',
    timestamp: '1700.0002',
  });
  assert.equal(calls.length, 4);
  assert.deepEqual(calls[0].body, { channel: 'D100', timestamp: '1700.0001', name: 'eyes' });
  assert.deepEqual(calls[2].body, { channel: 'D100', timestamp: '1700.0001', name: 'eyes' });
});
