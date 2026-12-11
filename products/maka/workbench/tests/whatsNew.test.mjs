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
  extractActionableSettingsLinks,
  parseSafeInternalSettingsRoute,
  resolveWhatsNewLink,
  sanitizeReleaseNotesMarkdown,
  sanitizeWhatsNewExternalUrl,
  summarizeReleaseNotes,
} from '../app/whatsNewCore.ts';

test('external URL filter strictly allows public HTTPS and rejects loopback, private, local, and malformed URLs', () => {
  assert.equal(
    sanitizeWhatsNewExternalUrl('https://github.com/apache/maka/releases/tag/v0.4.0'),
    'https://github.com/apache/maka/releases/tag/v0.4.0',
  );
  for (const rejected of [
    'http://github.com/apache/maka',
    'javascript:alert(1)',
    'file:///etc/passwd',
    'data:text/html,<script>alert(1)</script>',
    'https://user:pass@github.com/apache/maka',
    ' https://github.com/apache/maka ',
    'https://:443/foo',
    'https://evil.com\\foo',
    'https://localhost/releases',
    'https://sub.localhost/releases',
    'https://printer.local/releases',
    'https://service.internal/releases',
    'https://127.0.0.1/releases',
    'https://[::1]/releases',
    'https://[::ffff:127.0.0.1]/releases',
    'https://169.254.169.254/latest/meta-data',
    'https://10.0.0.1/secret',
    'https://172.16.0.1/secret',
    'https://192.168.1.1/secret',
    'https://100.64.0.1/secret',
    'https://[fd00::1]/secret',
    'https://[fe80::1]/secret',
  ]) {
    assert.equal(sanitizeWhatsNewExternalUrl(rejected), null, rejected);
  }
});

test('internal route filter enforces whitelist and platform-gated system-permissions', () => {
  assert.equal(parseSafeInternalSettingsRoute('maka-settings://channels'), 'channels');
  assert.equal(parseSafeInternalSettingsRoute('maka-settings://system-permissions'), null);
  assert.equal(
    parseSafeInternalSettingsRoute('maka-settings://system-permissions', {
      allowSystemPermissions: false,
    }),
    null,
  );
  assert.equal(
    parseSafeInternalSettingsRoute('maka-settings://system-permissions', {
      allowSystemPermissions: true,
    }),
    'system-permissions',
  );
  assert.equal(parseSafeInternalSettingsRoute('maka-settings://../evil'), null);
  assert.equal(parseSafeInternalSettingsRoute('maka-settings://channels?foo=bar'), null);
  assert.equal(parseSafeInternalSettingsRoute('maka-settings://arbitrary-route'), null);

  assert.deepEqual(resolveWhatsNewLink('maka-settings://plugins'), {
    kind: 'settings',
    route: 'plugins',
  });
  assert.equal(resolveWhatsNewLink('javascript:void(0)'), null);
});

test('markdown sanitizer blocks reference definitions, angle-bracket links, bare http autolinks, comments, and images', () => {
  const raw = [
    '<!-- release-notes-bot -->',
    '## What changed',
    '![tracker](https://tracker.invalid/pixel.png)',
    '![ref-img][img1]',
    '- Connect Discord & Telegram in [Channels](maka-settings://channels) or [click](javascript:alert(1)).',
    '- Angle bypass [xss](<javascript:alert(1)>) and <javascript:alert(2)> and <http://evil.example/x>.',
    '- Ref bypass [evil][badref] and [safe][goodref] and bare http://insecure.example/test and https://127.0.0.1/admin.',
    '- Try updated [Quick Tools](https://github.com/apache/maka/releases/tag/v0.4.0) and message predictions.',
    '- Read [local](file:///etc/hosts) safely.',
    '',
    '[badref]: javascript:alert(1)',
    '[badref2]: <http://evil.example/phish>',
    '[goodref]: https://github.com/apache/maka/releases/tag/v0.4.0',
    '[img1]: https://tracker.invalid/ref.png',
  ].join('\n');

  const sanitized = sanitizeReleaseNotesMarkdown(raw, { allowSystemPermissions: false });
  assert.equal(sanitized.includes('release-notes-bot'), false);
  assert.equal(sanitized.includes('tracker.invalid/pixel.png'), false);
  assert.equal(sanitized.includes('[badref]:'), false);
  assert.equal(sanitized.includes('[badref2]:'), false);
  assert.equal(sanitized.includes('](javascript:'), false);
  assert.equal(sanitized.includes('](<javascript:'), false);
  assert.equal(sanitized.includes('<javascript:'), false);
  assert.equal(sanitized.includes('<http://evil.example/x>'), false);
  assert.equal(sanitized.includes('\x60http://insecure.example/test\x60'), true);
  assert.equal(sanitized.includes('\x60https://127.0.0.1/admin\x60.'), true);
  assert.equal(sanitized.includes('file:///'), false);
  assert.equal(sanitized.includes('[Channels](maka-settings://channels)'), true);
  assert.equal(
    sanitized.includes('[goodref]: https://github.com/apache/maka/releases/tag/v0.4.0'),
    true,
  );
  assert.equal(
    sanitized.includes('[Quick Tools](https://github.com/apache/maka/releases/tag/v0.4.0)'),
    true,
  );

  const actions = extractActionableSettingsLinks(raw, { allowSystemPermissions: false });
  assert.deepEqual(
    actions.map((a) => a.route),
    ['channels', 'plugins', 'general'],
  );
});

test('summarizeReleaseNotes deduplicates identical highlights and skips reference definitions', () => {
  const raw = [
    '## Highlights',
    '- Faster startup',
    '- Faster startup',
    '- Improved Channels routing',
    '[ref]: https://github.com/apache/maka/releases/tag/v0.4.0',
  ].join('\n');
  assert.deepEqual(summarizeReleaseNotes(raw, 2), ['Faster startup', 'Improved Channels routing']);
});
