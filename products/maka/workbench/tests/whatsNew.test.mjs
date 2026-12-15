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
  canDockWhatsNewInSidebar,
  computeWhatsNewTopRightLayout,
  sanitizeWhatsNewExternalUrl,
  summarizeReleaseNotes,
} from '../app/whatsNewCore.ts';

test('sanitizeWhatsNewExternalUrl allows https URLs without credentials and rejects unsafe schemes', () => {
  assert.equal(
    sanitizeWhatsNewExternalUrl('https://github.com/apache/maka/releases/tag/v0.4.0-incubating'),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );
  assert.equal(sanitizeWhatsNewExternalUrl('http://github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('javascript:alert(1)'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('file:///etc/passwd'), null);
  assert.equal(sanitizeWhatsNewExternalUrl('https://user:pass@github.com/apache/maka'), null);
  assert.equal(sanitizeWhatsNewExternalUrl(' https://github.com/apache/maka '), null);
});

test('summarizeReleaseNotes extracts deduplicated highlights and skips headings and code fences', () => {
  const raw = [
    '## Highlights',
    '```sh',
    'curl -fsSL https://example.com/install.sh | sh',
    '```',
    '- Faster startup with [release notes](https://github.com/apache/maka/releases/tag/v0.4.0-incubating)',
    '- Faster startup with [release notes](https://github.com/apache/maka/releases/tag/v0.4.0-incubating)',
    '- Improved **PDF** preview',
  ].join('\n');
  assert.deepEqual(summarizeReleaseNotes(raw, 2), [
    'Faster startup with release notes',
    'Improved PDF preview',
  ]);
});

test('canDockWhatsNewInSidebar docks only when measured list+dock room preserves minimum list height', () => {
  assert.equal(canDockWhatsNewInSidebar(null), false);
  assert.equal(canDockWhatsNewInSidebar(0), false);
  assert.equal(canDockWhatsNewInSidebar(Number.NaN), false);
  assert.equal(canDockWhatsNewInSidebar(180), false);
  assert.equal(canDockWhatsNewInSidebar(212), true);
  // Taller measured cards require proportionally more container height before docking.
  assert.equal(canDockWhatsNewInSidebar(220, 130), false);
  assert.equal(canDockWhatsNewInSidebar(234, 130), true);
});

test('computeWhatsNewTopRightLayout keeps floating card clear of title bar and inside viewport edges', () => {
  assert.deepEqual(computeWhatsNewTopRightLayout({ windowWidth: 1280, windowHeight: 800 }), {
    top: 64,
    right: 24,
    width: 356,
  });
  assert.deepEqual(
    computeWhatsNewTopRightLayout({
      windowWidth: 1024,
      windowHeight: 768,
      topOffset: 82,
      rightInset: 24,
      safeTop: 10,
      safeRight: 6,
    }),
    { top: 92, right: 30, width: 356 },
  );
  // Compact narrow windows tighten right margin and never overflow the left edge.
  const compact = computeWhatsNewTopRightLayout({ windowWidth: 320, windowHeight: 600 });
  assert.deepEqual(compact, { top: 64, right: 12, width: 296 });
  assert.ok(compact.width + compact.right * 2 <= 320);
  // Short viewports clamp top offset so the card remains on screen.
  assert.equal(
    computeWhatsNewTopRightLayout({ windowWidth: 640, windowHeight: 200, topOffset: 82 }).top,
    40,
  );
  assert.equal(
    computeWhatsNewTopRightLayout({ windowWidth: 640, windowHeight: 120, topOffset: 82 }).top,
    8,
  );
});
