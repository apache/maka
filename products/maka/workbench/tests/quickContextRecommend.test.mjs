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
import {
  canReadClipboardForApp,
  clipboardFingerprint,
  createQuickContextSession,
  detectClipboardIntent,
  findBarFallback,
  isSensitiveClipboardText,
  isSensitiveSourceApp,
  MAX_CLIPBOARD_INTENT_BYTES,
} from '../app/quick-context.ts';
import {
  composeHomeRecommendations,
  contextualWeight,
  MAX_APPS_PER_ENTRY,
  MAX_RECOMMENDED,
  migrateUsage,
  parseLibraryToolKinds,
  parseUsage,
  ranked,
  recommended,
  recordUse,
  timeBucketFor,
} from '../app/quick-results.ts';

const localTime = (hour) => new Date(2026, 5, 15, hour, 30, 0, 0).getTime();

test('timeBucketFor partitions local hours into morning, afternoon, evening, and night', () => {
  assert.equal(timeBucketFor(localTime(5)), 'morning');
  assert.equal(timeBucketFor(localTime(11)), 'morning');
  assert.equal(timeBucketFor(localTime(12)), 'afternoon');
  assert.equal(timeBucketFor(localTime(17)), 'afternoon');
  assert.equal(timeBucketFor(localTime(18)), 'evening');
  assert.equal(timeBucketFor(localTime(22)), 'evening');
  assert.equal(timeBucketFor(localTime(23)), 'night');
  assert.equal(timeBucketFor(localTime(0)), 'night');
  assert.equal(timeBucketFor(localTime(4)), 'night');
});

test('contextual frecency boosts tools matching the foreground app and swaps across workspaces', () => {
  const now = localTime(10);
  let usage = {};
  for (let i = 0; i < 8; i++) {
    usage = recordUse(usage, 'browser-tool', now - (10 - i) * 60_000, {
      app: 'com.apple.Safari',
    });
  }
  for (let i = 0; i < 4; i++) {
    usage = recordUse(usage, 'ide-tool', now - (5 - i) * 60_000, {
      app: 'com.microsoft.VSCode',
    });
  }

  const candidates = [
    { key: 'browser-tool', remembered: true, match: 0 },
    { key: 'ide-tool', remembered: true, match: 0 },
  ];

  const inIde = recommended(candidates, usage, { app: 'com.microsoft.VSCode', now });
  assert.deepEqual(
    inIde.map((c) => c.key),
    ['ide-tool', 'browser-tool'],
  );

  const inBrowser = recommended(candidates, usage, { app: 'com.apple.Safari', now });
  assert.deepEqual(
    inBrowser.map((c) => c.key),
    ['browser-tool', 'ide-tool'],
  );
});

test('contextual frecency boosts items used in the same time-of-day bucket', () => {
  const morning = localTime(9);
  const evening = localTime(20);
  let usage = {};
  for (let i = 0; i < 5; i++) {
    usage = recordUse(usage, 'standup-note', morning - i * 60_000);
    usage = recordUse(usage, 'journal-note', evening - i * 60_000);
  }

  const candidates = [
    { key: 'standup-note', remembered: true, match: 0 },
    { key: 'journal-note', remembered: true, match: 0 },
  ];

  assert.equal(recommended(candidates, usage, { bucket: 'morning' })[0].key, 'standup-note');
  assert.equal(recommended(candidates, usage, { bucket: 'evening' })[0].key, 'journal-note');
});

test('ranked breaks equal-match ties with contextual frecency without overriding better matches', () => {
  const now = localTime(14);
  let usage = {};
  for (let i = 0; i < 6; i++) {
    usage = recordUse(usage, 'terminal-tool', now - i * 1000, { app: 'com.mitchellh.ghostty' });
  }
  const items = [
    { key: 'terminal-tool', match: 2 },
    { key: 'exact-match', match: 0 },
    { key: 'other-match-2', match: 2 },
  ];
  const ordered = ranked(items, usage, 10, { app: 'com.mitchellh.ghostty', now });
  assert.deepEqual(
    ordered.map((i) => i.key),
    ['exact-match', 'terminal-tool', 'other-match-2'],
  );
});

test('legacy usage records without apps or buckets remain lossless and upgrade on new uses', () => {
  const legacyRaw = JSON.stringify({
    'quick-library-ui/tool/uuid-1': { uses: 6, lastUsed: 1_700_000_000_000 },
    'applications-ui/tool/Safari': { uses: 3, lastUsed: 1_700_000_000_500 },
  });
  const parsed = parseUsage(legacyRaw);
  assert.ok(contextualWeight(parsed['applications-ui/tool/Safari']) > 0);

  const kinds = parseLibraryToolKinds(
    JSON.stringify([{ id: 'uuid-1', kind: 'link', name: 'Docs', value: 'https://example.com' }]),
  );
  const { value: migrated, migrated: changed } = migrateUsage(parsed, kinds);
  assert.equal(changed, true);
  assert.deepEqual(migrated['quick-library-ui/links/uuid-1'], {
    uses: 6,
    lastUsed: 1_700_000_000_000,
  });

  const updated = recordUse(migrated, 'quick-library-ui/links/uuid-1', localTime(9), {
    app: 'com.apple.Safari',
  });
  assert.equal(updated['quick-library-ui/links/uuid-1'].uses, 7);
  assert.deepEqual(updated['quick-library-ui/links/uuid-1'].apps, { 'com.apple.safari': 1 });
  assert.deepEqual(updated['quick-library-ui/links/uuid-1'].buckets, { morning: 1 });
});

test('recordUse bounds per-entry app buckets to MAX_APPS_PER_ENTRY while retaining top apps', () => {
  const now = localTime(15);
  let usage = {};
  for (let i = 0; i < 10; i++) {
    usage = recordUse(usage, 'tool-a', now + i, { app: 'com.heavy.ide' });
  }
  for (let i = 0; i < 6; i++) {
    usage = recordUse(usage, 'tool-a', now + 100 + i, { app: 'com.heavy.browser' });
  }
  for (let i = 0; i < MAX_APPS_PER_ENTRY + 5; i++) {
    usage = recordUse(usage, 'tool-a', now + 200 + i, { app: `com.transient.app${i}` });
  }

  const apps = usage['tool-a'].apps;
  assert.ok(apps);
  assert.equal(Object.keys(apps).length, MAX_APPS_PER_ENTRY);
  assert.equal(apps['com.heavy.ide'], 10);
  assert.equal(apps['com.heavy.browser'], 6);
  assert.equal(apps[`com.transient.app${MAX_APPS_PER_ENTRY + 4}`], 1);
});

test('detectClipboardIntent recognizes valid HTTP(S) URLs and rejects unsafe or credentialed URLs', () => {
  const url = detectClipboardIntent('  https://github.com/apache/maka/pull/7707  ');
  assert.equal(url?.kind, 'url');
  assert.equal(url?.url, 'https://github.com/apache/maka/pull/7707');
  assert.equal(url?.displayHost, 'github.com');
  assert.equal(url?.displayPath, '/apache/maka/pull/7707');

  assert.equal(detectClipboardIntent('http://localhost:3000/dashboard')?.kind, 'url');
  assert.equal(detectClipboardIntent('javascript:alert(1)'), null);
  assert.equal(detectClipboardIntent('file:///etc/passwd'), null);
  assert.equal(detectClipboardIntent('https://alice:s3cr3t@example.com/private'), null);
  assert.equal(detectClipboardIntent('https://example.com/cb?access_token=abcdef123456'), null);
  assert.equal(detectClipboardIntent('https://example.com/one\nhttps://example.com/two'), null);
});

test('detectClipboardIntent recognizes JSON objects/arrays and rejects primitives or sensitive payloads', () => {
  const obj = detectClipboardIntent('{"b":2,"a":[1,3]}');
  assert.equal(obj?.kind, 'json');
  assert.equal(obj?.rootType, 'object');
  assert.equal(obj?.entryCount, 2);
  assert.equal(obj?.formatted, '{\n  "b": 2,\n  "a": [\n    1,\n    3\n  ]\n}');
  assert.equal(obj?.minified, '{"b":2,"a":[1,3]}');

  const arr = detectClipboardIntent('[1, 2, 3]');
  assert.equal(arr?.kind, 'json');
  assert.equal(arr?.rootType, 'array');
  assert.equal(arr?.entryCount, 3);

  assert.equal(detectClipboardIntent('"just a string"'), null);
  assert.equal(detectClipboardIntent('42'), null);
  assert.equal(detectClipboardIntent('{"user":"alice","apiKey":"public-demo-value"}'), null);
  assert.equal(detectClipboardIntent('{"nested":{"password":"hunter2"}}'), null);
  assert.equal(detectClipboardIntent('{invalid json}'), null);
});

test('detectClipboardIntent recognizes 10-digit and 13-digit Unix timestamps and ignores out-of-range numbers', () => {
  const sec = detectClipboardIntent('1733622705');
  assert.equal(sec?.kind, 'timestamp');
  assert.equal(sec?.unit, 'seconds');
  assert.equal(sec?.epochMs, 1_733_622_705_000);
  assert.equal(sec?.iso, '2024-12-08T01:51:45.000Z');
  assert.match(sec?.local ?? '', /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} \(UTC[+-]\d{2}:\d{2}\)$/);

  const ms = detectClipboardIntent('1733622705123');
  assert.equal(ms?.kind, 'timestamp');
  assert.equal(ms?.unit, 'milliseconds');
  assert.equal(ms?.epochMs, 1_733_622_705_123);
  assert.equal(ms?.iso, '2024-12-08T01:51:45.123Z');

  assert.equal(detectClipboardIntent('8005551234'), null);
  assert.equal(detectClipboardIntent('123456789'), null);
  assert.equal(detectClipboardIntent('12345678901'), null);
});

test('detectClipboardIntent recognizes error stacks and ignores ordinary prose', () => {
  const jsStack = detectClipboardIntent(
    "TypeError: Cannot read properties of undefined (reading 'foo')\n    at render (src/app.ts:42:10)",
  );
  assert.equal(jsStack?.kind, 'error');
  assert.match(jsStack?.summary ?? '', /^TypeError: Cannot read properties/);

  const pyTrace = detectClipboardIntent(
    'Traceback (most recent call last):\n  File "main.py", line 18, in <module>\n    run()\nValueError: invalid literal for int()',
  );
  assert.equal(pyTrace?.kind, 'error');
  assert.equal(pyTrace?.summary, 'ValueError: invalid literal for int()');

  const rustPanic = detectClipboardIntent(
    "thread 'main' panicked at src/main.rs:14:5:\nindex out of bounds: the len is 2 but the index is 5",
  );
  assert.equal(rustPanic?.kind, 'error');

  const rustCompile = detectClipboardIntent(
    'error[E0382]: borrow of moved value: `config`\n  --> src/lib.rs:42:18',
  );
  assert.equal(rustCompile?.kind, 'error');

  const nodeErr = detectClipboardIntent('Error: ENOENT: no such file or directory, open "/tmp/x"');
  assert.equal(nodeErr?.kind, 'error');

  assert.equal(detectClipboardIntent('Error handling is an important design principle.'), null);
  assert.equal(detectClipboardIntent('Do not panic when deploying on Fridays.'), null);
});

test('isSensitiveClipboardText strictly blocks API keys, tokens, private keys, JWTs, and oversized text', () => {
  const secrets = [
    ['sk', 'proj', '1234567890abcdef1234567890abcdef'].join('-'),
    ['sk', 'ant', 'api03', '1234567890abcdef1234567890'].join('-'),
    ['ghp', '1234567890abcdef1234567890abcdef1234'].join('_'),
    ['github', 'pat', '11ABCDEF0123456789', 'abcdef0123456789'].join('_'),
    ['AKIA', 'IOSFODNN7EXAMPLE'].join(''),
    ['AIza', 'SyD-1234567890abcdefghijklmnopqrstuvw'].join(''),
    ['xoxb', '123456789012', '1234567890123', 'abcdef123456'].join('-'),
    ['glpat', '1234567890abcdefghij'].join('-'),
    ['Bearer ', 'eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9', '.testtoken123'].join(''),
    [
      'eyJhbGciOiJIUzI1NiJ9',
      'eyJzdWIiOiIxMjM0NTY3ODkwIn0',
      'dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U',
    ].join('.'),
    [
      '-----BEGIN ',
      'PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcw\n-----END ',
      'PRIVATE KEY-----',
    ].join(''),
    [
      '-----BEGIN OPENSSH ',
      'PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE=\n-----END OPENSSH ',
      'PRIVATE KEY-----',
    ].join(''),
    ['postgres://', 'admin:supersecret', '@db.internal:5432/prod'].join(''),
    ['TypeError: auth failed with Bearer ', 'sk', '-', '1234567890abcdef1234567890'].join(''),
    ['OPENAI_API_KEY=', 'sk', '-', '1234567890abcdef1234567890'].join(''),
    '{"ok":true,"token":"abc"}'.repeat(600),
    'a'.repeat(MAX_CLIPBOARD_INTENT_BYTES + 1),
    'hello\u0000world',
  ];

  for (const sample of secrets) {
    assert.equal(
      isSensitiveClipboardText(sample),
      true,
      `expected sensitive: ${sample.slice(0, 40)}`,
    );
    assert.equal(
      detectClipboardIntent(sample),
      null,
      `expected null intent: ${sample.slice(0, 40)}`,
    );
  }

  assert.notEqual(clipboardFingerprint('{"a":1}'), clipboardFingerprint('{"a":2}'));
});

test('composeHomeRecommendations never displaces unread reminders and caps clipboard intent to one slot', () => {
  const unread1 = { key: 'unread-1', recommendedAt: 200 };
  const unread2 = { key: 'unread-2', recommendedAt: 100 };
  const freq1 = { key: 'freq-1' };
  const freq2 = { key: 'freq-2' };
  const freq3 = { key: 'freq-3' };
  const clip = { key: 'clipboard-intent/json/abc' };

  const mixed = composeHomeRecommendations({
    personalized: [unread1, unread2, freq1, freq2, freq3],
    contextRow: clip,
    tools: [],
    commandId: (row) => row.key,
    usageLoaded: true,
  });
  assert.deepEqual(
    mixed.map((r) => r.key),
    ['unread-1', 'unread-2', 'clipboard-intent/json/abc', 'freq-1'],
  );
  assert.equal(mixed.length, MAX_RECOMMENDED);

  const fourUnread = [
    { key: 'u1', recommendedAt: 400 },
    { key: 'u2', recommendedAt: 300 },
    { key: 'u3', recommendedAt: 200 },
    { key: 'u4', recommendedAt: 100 },
  ];
  const fullUnread = composeHomeRecommendations({
    personalized: [...fourUnread, freq1],
    contextRow: clip,
    tools: [],
    commandId: (row) => row.key,
    usageLoaded: true,
  });
  assert.deepEqual(
    fullUnread.map((r) => r.key),
    ['u1', 'u2', 'u3', 'u4'],
  );

  const starterTools = [
    { key: 'maka.quick-chat/bot' },
    { key: 'maka.applications/search' },
    { key: 'maka.clipboard-history/history' },
    { key: 'maka.screenshot/capture' },
    { key: 'maka.file-search/search' },
  ];
  const freshWithClip = composeHomeRecommendations({
    personalized: [],
    contextRow: clip,
    tools: starterTools,
    commandId: (row) => row.key,
    usageLoaded: true,
  });
  assert.deepEqual(
    freshWithClip.map((r) => r.key),
    [
      'clipboard-intent/json/abc',
      'maka.quick-chat/bot',
      'maka.applications/search',
      'maka.clipboard-history/history',
    ],
  );
});

test('findBarFallback discovers enabled bar fallbacks without hardcoding plugin IDs', () => {
  const rowOnly = [
    {
      tool: 'quick-chat',
      handle: {
        fallbacks: () => [{ id: 'ask', title: 'Ask Maka', placement: 'row', run() {} }],
      },
    },
  ];
  assert.equal(findBarFallback(rowOnly, 'hello'), null);

  const withBarAndModEnter = [
    {
      tool: 'custom-bar',
      handle: {
        fallbacks: () => [{ id: 'bar-1', title: 'Custom Bar', placement: 'bar', run() {} }],
      },
    },
    {
      tool: 'quick-qa',
      handle: {
        fallbacks: () => [{ id: 'qa', title: 'Quick question', shortcut: 'mod+enter', run() {} }],
      },
    },
  ];
  assert.equal(findBarFallback(withBarAndModEnter, 'explain')?.tool, 'quick-qa');
});

test('isSensitiveSourceApp and canReadClipboardForApp block password managers and fail closed', () => {
  const blockedApps = [
    'com.1password.1password',
    'com.agilebits.onepassword7',
    '1password.exe',
    'com.bitwarden.desktop',
    'bitwarden.exe',
    'org.keepassxc.keepassxc',
    'keepassxc.exe',
    'keepass.exe',
    'com.apple.Passwords',
    'com.apple.keychainaccess',
    'Keychain Access',
    'Passwords',
    'com.dashlane.Dashlane',
    'dashlane.exe',
    'com.lastpass.LastPass',
    'lastpass.exe',
    'in.sinew.Enpass-Desktop',
    'enpass.exe',
    'me.proton.pass.electron',
    'Proton Pass',
    'protonpass.exe',
    'com.nordpass.macos.NordPass',
    'nordpass.exe',
    'CredentialUIBroker.exe',
  ];
  for (const app of blockedApps) {
    assert.equal(isSensitiveSourceApp(app), true, `expected blocked: ${app}`);
    assert.equal(canReadClipboardForApp(app), false, `expected clipboard blocked: ${app}`);
  }

  for (const unknown of [null, undefined, '', '   ']) {
    assert.equal(canReadClipboardForApp(unknown), false);
  }

  for (const safe of [
    'com.microsoft.VSCode',
    'code.exe',
    'com.apple.Safari',
    'chrome.exe',
    'com.mongodb.compass',
    'com.mitchellh.ghostty',
  ]) {
    assert.equal(isSensitiveSourceApp(safe), false, `expected safe: ${safe}`);
    assert.equal(canReadClipboardForApp(safe), true, `expected clipboard allowed: ${safe}`);
  }
});

test('isSensitiveClipboardText blocks OAuth/signed URLs, JSON/log credentials, vendor keys, and high-entropy secrets', () => {
  const bypassCases = [
    [
      'https://app.example.com/callback#access_token=',
      'ya29',
      '.a0AfH6SMC_real_secret_token_123456',
    ].join(''),
    'https://my-private-bucket.s3.amazonaws.com/report.pdf?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=EXAMPLE&X-Amz-Signature=9f8e7d6c5b4a3210abcdef1234567890',
    [
      'https://app.example.com/oauth/callback?code=',
      '4/0AX4',
      'XfWh_very_secret_oauth_code_12345&state=xyz',
    ].join(''),
    'Error: ENOENT failed for {"password": "SuperSecretPassword123", "user": "root"}',
    [
      'TypeError: bad config AWS_SECRET_ACCESS_KEY=',
      'wJalrXUtnFEMI',
      '/K7MDENG/bPxRfiCYEXAMPLEKEY',
    ].join(''),
    'HttpError: 401 failed with Cookie: session_id=s%3A9f8e7d6c5b4a3210abcdef; csrf=12345',
    'FetchError: 403 header X-Api-Key: 9f8e7d6c5b4a3210abcdef1234567890',
    `StripeError: invalid key ${['whsec', '1234567890abcdef1234567890abcdef'].join('_')}`,
    `StripeError: invalid key ${['rk', 'live', '1234567890abcdef1234567890abcdef'].join('_')}`,
    `MailError: auth failed ${['SG', '1234567890abcdefghijkl', '1234567890abcdefghijkl123456'].join('.')}`,
    `Error: rejected token ${['dop', 'v1', '0123456789abcdef0123456789abcdef0123456789abcdef'].join('_')}`,
    'Error: rejected raw secret 4f9K2mPq8Lx7Zw3Rv6Tn1Yb5Hc0Jd8Ae',
  ];

  for (const sample of bypassCases) {
    assert.equal(
      isSensitiveClipboardText(sample),
      true,
      `expected sensitive: ${sample.slice(0, 60)}`,
    );
    assert.equal(
      detectClipboardIntent(sample),
      null,
      `expected null intent: ${sample.slice(0, 60)}`,
    );
  }

  // Ensure ordinary non-sensitive logs and errors remain recognized.
  assert.equal(
    detectClipboardIntent('SyntaxError: Unexpected token: identifier at src/parser.ts:12:4')?.kind,
    'error',
  );
  assert.equal(
    detectClipboardIntent(
      'Error: build failed on commit 9f8e7d6c5b4a3210abcdef1234567890abcdef12\n    at build (src/ci.ts:18:5)',
    )?.kind,
    'error',
  );
});

test('detectClipboardIntent fails closed on deeply nested or oversized JSON and blocks sensitive JSON stems/numbers', () => {
  const sensitiveJsonSamples = [
    JSON.stringify({
      SecretAccessKey: ['wJalrXUtnFEMI', 'K7MDENG'].join('/'),
      SessionToken: ['FwoGZXIv', 'YXdz'].join(''),
    }),
    '{"db_password":"local-dev-password"}',
    '{"headers":{"x-api-key":"abc12345"}}',
    '{"pin":123456}',
    JSON.stringify([
      ...Array.from({ length: 70 }, (_, idx) => ({ id: idx })),
      { nested: { db_password: 'hidden-beyond-64' } },
    ]),
  ];
  for (const sample of sensitiveJsonSamples) {
    assert.equal(
      detectClipboardIntent(sample),
      null,
      `expected rejected JSON: ${sample.slice(0, 60)}`,
    );
  }

  // Depth > 8 must fail closed.
  let deep = { ok: true };
  for (let i = 0; i < 10; i++) deep = { nested: deep };
  assert.equal(detectClipboardIntent(JSON.stringify(deep)), null);

  // Node budget exceeded (> 256 nodes) must fail closed.
  const wide = Array.from({ length: 260 }, (_, idx) => idx);
  assert.equal(detectClipboardIntent(JSON.stringify(wide)), null);

  // Rejected sensitive, overly deep, or oversized JSON must never fall through to detectError.
  const jsonFallthroughCases = [
    JSON.stringify({
      otp: '482910',
      trace: 'Traceback (most recent call last):\n  File "auth.py", line 12',
    }),
    JSON.stringify({
      card_number: '4111111111111111',
      cvv: '734',
      log: "thread 'worker' panicked at 'decline'",
    }),
    JSON.stringify({
      pin: 1234,
      error: 'TypeError: boom\n  at auth.ts:10:2',
    }),
    '{"a":{"b":{"c":{"d":{"e":{"f":{"g":{"h":{"i":{"otp":"482910","err":"Traceback (most recent call last):"}}}}}}}}}}',
    JSON.stringify([
      ...Array.from({ length: 260 }, (_, idx) => idx),
      'Traceback (most recent call last):\n  File "worker.py", line 4',
    ]),
  ];
  for (const sample of jsonFallthroughCases) {
    assert.equal(
      detectClipboardIntent(sample),
      null,
      `expected rejected JSON without error fallthrough: ${sample.slice(0, 60)}`,
    );
  }

  const safeJson = detectClipboardIntent('{"key":"theme","value":"dark","hasPassword":false}');
  assert.equal(safeJson?.kind, 'json');
});

test('detectClipboardIntent blocks sensitive URL query/hash params, high-entropy params, and delimited log credentials', () => {
  const bypassCases = [
    'https://api.example.com/v1/users?x-api-key=abcdef123456',
    'https://app.example.com/login?session_token=abcdef123456',
    'https://app.example.com/login#session_token=abcdef123456',
    'https://app.example.com/#/auth?reset_token=abcdef123456',
    'https://gitlab.example.com/api/v4/projects?private_token=abcdef123456',
    'https://app.example.com/cb?access-token=abcdef123456',
    'https://app.example.com/cb?client-secret=abcdef123456',
    'https://app.example.com/hook?webhook_secret=abcdef123456',
    'https://api.example.com/v1/data?k=aB3dE6gH9jK2mN5pQ8rS1tU4vW7xY0zA2cE5',
    'https://api.example.com/v1/reset#aB3dE6gH9jK2mN5pQ8rS1tU4vW7xY0zA2cE5',
    'https://app.example.com/go?next=https%3A%2F%2Fapi.example.com%2Fv1%3Fprivate_token%3Dabcdef123456',
    'Error: fetch failed GET https://api.example.com/v1/data?k=aB3dE6gH9jK2mN5pQ8rS1tU4vW7xY0zA2cE5\n  at fetch.ts:10:2',
    'Error: db connect failed (password=supersecret123)\n  at db.ts:42:10',
    'TypeError: request failed [api_key=my_prod_key_12345]\n  at client.ts:15:5',
    'Error: 401;Cookie=session=abc123def456\n  at http.ts:8:3',
    'Error: 403 (X-Api-Key: abcdef123456)\n  at http.ts:8:3',
    'Error: 401 (Authorization: Bearer abcdef123456)\n  at http.ts:8:3',
    'Error: login failed password="!@#$%secret"\n  at auth.ts:10:1',
    'Error: login failed password=!@#$%secret\n  at auth.ts:10:1',
  ];

  for (const sample of bypassCases) {
    assert.equal(
      isSensitiveClipboardText(sample),
      true,
      `expected sensitive: ${sample.slice(0, 60)}`,
    );
    assert.equal(
      detectClipboardIntent(sample),
      null,
      `expected null intent: ${sample.slice(0, 60)}`,
    );
  }

  assert.equal(
    detectClipboardIntent('https://docs.example.com/search?code=en&auth=false&page=2#install')
      ?.kind,
    'url',
  );
});

test('detectClipboardIntent stays linear on adversarial 8KB inputs without ReDoS backtracking', () => {
  // Warm up regex compilation before timing.
  detectClipboardIntent('Error: warmup\n  at app.ts:1:1');

  const adversarialInputs = [
    `Error: ${'a.'.repeat(3500)}`,
    `Error: ${'x'.repeat(7000)}\n  at ${'a'.repeat(1000)}`,
    `Error: boom\n${'\n'.repeat(4000)}x`,
    `Error: boom\n  at ${'('.repeat(4000)}`,
    `Error: boom\n  at ${'f(a'.repeat(2500)}`,
    `password="${'a'.repeat(8000)}`,
    `https://api.example.com/v1?${'a=1&'.repeat(2000)}`,
  ];

  for (const sample of adversarialInputs) {
    assert.ok(Buffer.byteLength(sample, 'utf8') <= MAX_CLIPBOARD_INTENT_BYTES);
    const started = performance.now();
    detectClipboardIntent(sample);
    const elapsedMs = performance.now() - started;
    assert.ok(
      elapsedMs < 30,
      `expected <30ms for 8KB adversarial input (${sample.slice(0, 32)}...), got ${elapsedMs.toFixed(2)}ms`,
    );
  }
});

test('detectClipboardIntent omits URL query and hash values from displayPath', () => {
  const withQueryAndHash = detectClipboardIntent(
    'https://docs.example.com/guide/start?page=2&lang=en#install',
  );
  assert.equal(withQueryAndHash?.kind, 'url');
  assert.equal(
    withQueryAndHash?.url,
    'https://docs.example.com/guide/start?page=2&lang=en#install',
  );
  assert.equal(withQueryAndHash?.displayHost, 'docs.example.com');
  assert.equal(withQueryAndHash?.displayPath, '/guide/start?…');

  const withHashOnly = detectClipboardIntent('https://docs.example.com/guide/start#install');
  assert.equal(withHashOnly?.kind, 'url');
  assert.equal(withHashOnly?.displayPath, '/guide/start');
});

test('UTF-16 surrogate pairs are never split on truncation and lone surrogates do not skip bytes', () => {
  const emojiPath = `/${'a'.repeat(70)}😀tail`;
  const url = detectClipboardIntent(`https://example.com${emojiPath}`);
  assert.equal(url?.kind, 'url');
  const display = url?.displayPath ?? '';
  assert.ok(display.endsWith('…'));
  const beforeEllipsis = display.charCodeAt(display.length - 2);
  assert.equal(beforeEllipsis >= 0xd800 && beforeEllipsis <= 0xdbff, false);

  const errorLine = `TypeError: ${'x'.repeat(83)}😀overflow`;
  const err = detectClipboardIntent(errorLine);
  assert.equal(err?.kind, 'error');
  const summary = err?.summary ?? '';
  assert.ok(summary.endsWith('…'));
  const summaryCharBeforeEllipsis = summary.charCodeAt(summary.length - 2);
  assert.equal(summaryCharBeforeEllipsis >= 0xd800 && summaryCharBeforeEllipsis <= 0xdbff, false);

  // Lone high surrogates count as 3 UTF-8 bytes without swallowing the following ASCII char.
  const lonePairs = '\ud800a'.repeat(2049); // 2049 * (3 + 1) = 8196 bytes > 8192, length 4098 <= 8192
  assert.equal(isSensitiveClipboardText(lonePairs), true);
});

test('detectError avoids false positives on standalone Go file references while preserving Go panics', () => {
  assert.equal(detectClipboardIntent('Review comment:\n  pkg/server.go:42 looks good'), null);
  assert.equal(
    detectClipboardIntent(
      'panic: boom\n\ngoroutine 1 [running]:\nmain.main()\n\t/app/main.go:12 +0x25',
    )?.kind,
    'error',
  );
  assert.equal(
    detectClipboardIntent('goroutine 7 [running]:\nmain.serve()\n\tpkg/server.go:42')?.kind,
    'error',
  );
});

test('recordUse and contextualWeight safely handle Object.prototype property names as app IDs', () => {
  const now = localTime(11);
  let usage = {};
  for (const appName of ['constructor', 'toString', '__proto__']) {
    usage = recordUse(usage, 'proto-tool', now, { app: appName });
    usage = recordUse(usage, 'proto-tool', now + 1000, { app: appName });
  }
  const apps = usage['proto-tool'].apps;
  assert.ok(apps);
  assert.equal(Object.hasOwn(apps, 'constructor'), true);
  assert.equal(apps.constructor, 2);
  assert.equal(Object.hasOwn(apps, 'tostring'), true);
  assert.equal(apps.tostring, 2);
  assert.equal(Object.hasOwn(apps, '__proto__'), true);
  assert.equal(apps['__proto__'], 2);
  assert.ok(
    contextualWeight(usage['proto-tool'], { app: 'constructor', now: now + 2000 }) >
      contextualWeight(usage['proto-tool'], { app: 'other.app', now: now + 2000 }),
  );
});

test('createQuickContextSession captures foreground app before focus, blocks password managers, and cleans up on close', async () => {
  const events = [];
  let opened = false;
  let currentApp = null;
  let currentIntent = null;
  let clipboardCalls = 0;

  const session = createQuickContextSession({
    host: {
      async frontmostApplication() {
        events.push('frontmost');
        return 'code.exe';
      },
      async clipboardTextChange() {
        clipboardCalls += 1;
        events.push('clipboard');
        return { change: 1, text: 'https://example.com/docs' };
      },
    },
    setApp: (app) => {
      currentApp = app;
    },
    setIntent: (intent) => {
      currentIntent = intent;
    },
    setOpenAt: () => {},
    isEnabled: () => true,
    isOpened: () => opened,
  });

  const committed = await session.openBeforeFocus(() => {
    events.push(`commit:${currentApp}:${currentIntent?.kind ?? 'none'}`);
    opened = true;
    session.sync(true, true);
  });

  assert.equal(committed, true);
  assert.deepEqual(events, ['frontmost', 'clipboard', 'commit:code.exe:url']);
  assert.equal(clipboardCalls, 1);

  // Closing immediately clears frontmostApp and clipboard intent from memory.
  opened = false;
  session.sync(false, true);
  assert.equal(currentApp, null);
  assert.equal(currentIntent, null);

  // Password manager foreground app must prevent clipboardTextChange from being called at all.
  let pwClipboardCalls = 0;
  let pwIntent = {
    kind: 'url',
    fingerprint: 'stale',
    url: 'https://a.test',
    displayHost: 'a.test',
    displayPath: '',
  };
  const pwSession = createQuickContextSession({
    host: {
      async frontmostApplication() {
        return '1password.exe';
      },
      async clipboardTextChange() {
        pwClipboardCalls += 1;
        return { change: 2, text: 'https://should-never-read.example.com' };
      },
    },
    setApp: () => {},
    setIntent: (intent) => {
      pwIntent = intent;
    },
    setOpenAt: () => {},
    isEnabled: () => true,
    isOpened: () => true,
  });
  await pwSession.openBeforeFocus(() => {});
  assert.equal(pwClipboardCalls, 0);
  assert.equal(pwIntent, null);

  // Closing while a slow clipboard read is in flight discards the late result.
  let resolveLateClipboard;
  let lateOpened = false;
  let lateIntent = null;
  const lateSession = createQuickContextSession({
    host: {
      async frontmostApplication() {
        return 'com.apple.Safari';
      },
      clipboardTextChange() {
        return new Promise((resolve) => {
          resolveLateClipboard = resolve;
        });
      },
    },
    setApp: () => {},
    setIntent: (intent) => {
      lateIntent = intent;
    },
    setOpenAt: () => {},
    isEnabled: () => true,
    isOpened: () => lateOpened,
    clipboardGraceMs: 5,
  });
  await lateSession.openBeforeFocus(() => {
    lateOpened = true;
    lateSession.sync(true, true);
  });
  lateOpened = false;
  lateSession.sync(false, true);
  resolveLateClipboard({ change: 9, text: 'https://late.example.com' });
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(lateIntent, null);
});
