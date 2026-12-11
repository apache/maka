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
  compareSemver,
  createWhatsNewStorageStateMachine,
  extractActionableSettingsLinks,
  isVersionUpgrade,
  parseSafeInternalSettingsRoute,
  resolveWhatsNewLink,
  sanitizeReleaseNotesMarkdown,
  sanitizeWhatsNewExternalUrl,
  summarizeReleaseNotes,
  WHATS_NEW_STORAGE_LAST_SEEN_KEY,
} from '../app/whatsNewCore.ts';

function makeMemoryStorage() {
  const map = new Map();
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
  };
}

test('version upgrade detection handles SemVer, prereleases, same version, and downgrades', () => {
  assert.equal(isVersionUpgrade(null, '0.3.0'), false);
  assert.equal(isVersionUpgrade('0.3.0', '0.3.0'), false);
  assert.equal(isVersionUpgrade('0.4.0', '0.3.9'), false);
  assert.equal(isVersionUpgrade('0.3.0', '0.4.0'), true);
  assert.equal(isVersionUpgrade('0.4.0-nightly.1', '0.4.0-nightly.2'), true);
  assert.equal(isVersionUpgrade('0.4.0-nightly.2', '0.4.0'), true);
  assert.equal(isVersionUpgrade('0.4.0', '0.4.0-nightly.3'), false);
  assert.equal(compareSemver('invalid', '0.3.0'), null);
});

test('storage state machine stays silent on fresh install, presents once on upgrade with pre-cached notes, and resists downgrade', async () => {
  const storage = makeMemoryStorage();

  const fresh = createWhatsNewStorageStateMachine(storage, { currentVersion: '0.3.0' });
  const first = await fresh.evaluateOnStartup();
  assert.equal(first.shouldPresent, false);
  assert.equal(first.previousVersion, null);
  assert.equal(storage.map.get(WHATS_NEW_STORAGE_LAST_SEEN_KEY), '0.3.0');

  await fresh.cacheReleaseNotes(
    '0.4.0',
    '## Highlights\n- New Channels support\n- Faster startup',
    'https://github.com/apache/maka/releases/tag/v0.4.0',
  );

  const sameRestart = await fresh.evaluateOnStartup();
  assert.equal(sameRestart.shouldPresent, false);

  const upgraded = createWhatsNewStorageStateMachine(storage, { currentVersion: '0.4.0' });
  const onUpgrade = await upgraded.evaluateOnStartup();
  assert.equal(onUpgrade.shouldPresent, true);
  assert.equal(onUpgrade.previousVersion, '0.3.0');
  assert.equal(onUpgrade.notes, '## Highlights\n- New Channels support\n- Faster startup');
  assert.equal(onUpgrade.releaseUrl, 'https://github.com/apache/maka/releases/tag/v0.4.0');

  await upgraded.dismiss();
  const afterDismiss = await upgraded.evaluateOnStartup();
  assert.equal(afterDismiss.shouldPresent, false);
  assert.equal(afterDismiss.notes, '## Highlights\n- New Channels support\n- Faster startup');

  const downgrade = createWhatsNewStorageStateMachine(storage, { currentVersion: '0.3.5' });
  const onDowngrade = await downgrade.evaluateOnStartup();
  assert.equal(onDowngrade.shouldPresent, false);
  assert.equal(storage.map.get(WHATS_NEW_STORAGE_LAST_SEEN_KEY), '0.4.0');
});

test('external URL and internal route filters strictly reject unsafe protocols and injections', () => {
  assert.equal(
    sanitizeWhatsNewExternalUrl('https://github.com/apache/maka/releases/tag/v0.4.0'),
    'https://github.com/apache/maka/releases/tag/v0.4.0',
  );
  assert.equal(sanitizeWhatsNewExternalUrl('http://github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('javascript:alert(1)'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('file:///etc/passwd'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('data:text/html,<script>alert(1)</script>'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('https://user:pass@github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl(' https://github.com/apache/maka '), null);

  assert.equal(parseSafeInternalSettingsRoute('maka-settings://channels'), 'channels');
  assert.equal(
    parseSafeInternalSettingsRoute('maka-settings://system-permissions', { isWeb: true }),
    null,
  );
  assert.equal(
    parseSafeInternalSettingsRoute('maka-settings://system-permissions', { isWeb: false }),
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

test('markdown sanitizer strips comments/images/unsafe links and extracts highlights & actionable settings routes', () => {
  const raw = [
    '<!-- release-notes-bot -->',
    '## What changed',
    '![tracker](https://tracker.invalid/pixel.png)',
    '- Connect Discord & Telegram in [Channels](maka-settings://channels) or [click](javascript:alert(1)).',
    '- Try updated [Quick Tools](https://github.com/apache/maka/releases/tag/v0.4.0) and message predictions.',
    '- Read [local](file:///etc/hosts) safely.',
  ].join('\n');

  const sanitized = sanitizeReleaseNotesMarkdown(raw);
  assert.equal(sanitized.includes('release-notes-bot'), false);
  assert.equal(sanitized.includes('tracker.invalid'), false);
  assert.equal(sanitized.includes('javascript:'), false);
  assert.equal(sanitized.includes('file:///'), false);
  assert.equal(sanitized.includes('[Channels](maka-settings://channels)'), true);
  assert.equal(
    sanitized.includes('[Quick Tools](https://github.com/apache/maka/releases/tag/v0.4.0)'),
    true,
  );

  const highlights = summarizeReleaseNotes(raw, 2);
  assert.equal(highlights.length, 2);
  assert.equal(highlights[0].includes('Channels'), true);
  assert.equal(highlights[1].includes('Quick Tools'), true);

  const actions = extractActionableSettingsLinks(raw, { isWeb: false });
  assert.deepEqual(
    actions.map((a) => a.route),
    ['channels', 'plugins', 'general'],
  );
});
