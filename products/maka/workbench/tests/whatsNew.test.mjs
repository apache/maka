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
  extractPreUpdateHighlights,
  extractPreUpdateReleaseUrl,
  openSafeWhatsNewUrl,
  resolveLocalizedHighlights,
  resolveWhatsNewNotes,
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

test('extractPreUpdateHighlights reads highlights only, cleans markdown, and caps item count without JS truncation', () => {
  const longLine = 'Improved performance across ' + 'very-long-segment-'.repeat(10) + '🚀';
  assert.deepEqual(
    extractPreUpdateHighlights(
      {
        highlights: [
          '## Highlights',
          '```sh',
          'echo ignored',
          '```',
          '- **Faster** startup	with [links](https://example.com)',
          '- Improved `PDF` preview',
          '- Improved PDF preview',
          `- ${longLine}`,
          '- Fourth highlight should be dropped',
        ].join('\n'),
      },
      3,
    ),
    ['Faster startup with links', 'Improved PDF preview', longLine],
  );
});

test('extractPreUpdateHighlights ignores notes when highlights is absent or empty', () => {
  const nightly = {
    version: '0.3.0-nightly.20261211.82',
    highlights: null,
    notes:
      'Unofficial developer nightly build 0.3.0-nightly.20261211.82 (abcdef123456). Not an official Apache Software Foundation release.',
    releaseUrl: 'https://github.com/apache/maka/releases/tag/nightly',
  };
  assert.deepEqual(extractPreUpdateHighlights(nightly), []);
  assert.equal(extractPreUpdateReleaseUrl(nightly), null);

  const releaseWithoutHighlights = {
    version: '0.4.0',
    highlights: null,
    notes: 'Apache Maka 0.4.0 (incubating) (abcdef123456)',
    releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  };
  assert.deepEqual(extractPreUpdateHighlights(releaseWithoutHighlights), []);
  assert.equal(
    extractPreUpdateReleaseUrl(releaseWithoutHighlights),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );

  assert.deepEqual(
    extractPreUpdateHighlights({
      highlights: '   \n# Heading  ',
      notes: '- Should not fall back to notes',
    }),
    [],
  );
  assert.deepEqual(extractPreUpdateHighlights(null), []);
  assert.deepEqual(extractPreUpdateHighlights(undefined), []);
});

test('openSafeWhatsNewUrl handles opened true, opened false, rejections, and unsafe URLs', async () => {
  const url = 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating';

  let openedUrl = null;
  let failureCount = 0;
  const ok = await openSafeWhatsNewUrl(url, {
    open: async (target) => {
      openedUrl = target;
      return { opened: true };
    },
    onFailure: () => {
      failureCount += 1;
    },
  });
  assert.equal(ok, true);
  assert.equal(openedUrl, url);
  assert.equal(failureCount, 0);

  let notOpenedReason = 'unset';
  const notOpened = await openSafeWhatsNewUrl(url, {
    open: async () => ({ opened: false }),
    onFailure: (reason) => {
      notOpenedReason = reason;
    },
  });
  assert.equal(notOpened, false);
  assert.equal(notOpenedReason, undefined);

  const boom = new Error('browser unavailable');
  let rejectedReason = null;
  const rejected = await openSafeWhatsNewUrl(url, {
    open: async () => {
      throw boom;
    },
    onFailure: (reason) => {
      rejectedReason = reason;
    },
  });
  assert.equal(rejected, false);
  assert.equal(rejectedReason, boom);

  let unsafeCalled = false;
  const unsafe = await openSafeWhatsNewUrl('javascript:alert(1)', {
    open: async () => {
      unsafeCalled = true;
      return { opened: true };
    },
    onFailure: () => {
      unsafeCalled = true;
    },
  });
  assert.equal(unsafe, false);
  assert.equal(unsafeCalled, false);
});

test('extractPreUpdateReleaseUrl pins to offered version, hides rolling tags, and filters unsafe schemes', () => {
  // Staged Nightly .87 snapshot keeps its .87 highlights while hiding rolling release URLs
  // that can drift to .88 (or another build).
  const stagedNightly87 = {
    version: '0.4.0-nightly.20261214.87',
    highlights: '- Faster cold start\n- New diff copy button',
    releaseUrl: 'https://github.com/apache/maka/releases/tag/nightly',
  };
  assert.deepEqual(extractPreUpdateHighlights(stagedNightly87, 3), [
    'Faster cold start',
    'New diff copy button',
  ]);
  assert.deepEqual(extractPreUpdateHighlights(stagedNightly87, 2), [
    'Faster cold start',
    'New diff copy button',
  ]);
  assert.equal(extractPreUpdateReleaseUrl(stagedNightly87), null);
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-nightly.20261214.87',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/nightly-previous',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-nightly.20261214.87',
      releaseUrl: 'https://github.com/apache/maka/releases/latest',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-nightly.20261214.87',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/latest',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-nightly.20261214.87',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-nightly.20261214.88',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-nightly.20261214.87',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-nightly.20261214.87',
    }),
    'https://github.com/apache/maka/releases/tag/v0.4.0-nightly.20261214.87',
  );

  // Immutable release tags matching the offered version are preserved.
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    }),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0',
    }),
    'https://github.com/apache/maka/releases/tag/v0.4.0',
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0-incubating',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    }),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );

  // Mismatched tags, missing version, or unsafe URLs are rejected.
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.1-incubating',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0',
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-rc.1',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({
      version: '0.4.0',
      releaseUrl: 'http://github.com/apache/maka/releases/tag/v0.4.0',
    }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({ version: '0.4.0', releaseUrl: 'javascript:alert(1)' }),
    null,
  );
  assert.equal(
    extractPreUpdateReleaseUrl({ version: '0.4.0', releaseUrl: 'file:///tmp/notes.md' }),
    null,
  );
  assert.equal(extractPreUpdateReleaseUrl({ version: '0.4.0', releaseUrl: null }), null);
  assert.equal(extractPreUpdateReleaseUrl(undefined), null);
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
  // Multi-section sidebar refuses docking if tasks body would collapse to 0pt (e.g. 324pt).
  const threeLongSections = {
    sectionGap: 8,
    tasks: { visible: true, expanded: true, headerHeight: 32, contentHeight: 320 },
    rooms: { visible: true, expanded: true, headerHeight: 32, contentHeight: 96 },
    chats: { visible: true, expanded: true, headerHeight: 32, contentHeight: 320 },
  };
  assert.equal(canDockWhatsNewInSidebar(324, 0, threeLongSections), false);
  assert.equal(canDockWhatsNewInSidebar(404, 0, threeLongSections), false);
  assert.equal(canDockWhatsNewInSidebar(424, 0, threeLongSections), true);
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

test('resolveLocalizedHighlights negotiates UI locale via plugin-sdk and falls back cleanly to English', () => {
  const english = "### Highlights\n\n- Faster cold start\n- Sidebar What's New dock";
  const localized = {
    'zh-CN': '### 更新亮点\n\n- 冷启动提速\n- 侧边栏更新提示卡片',
    'zh-TW': '### 更新亮點\n\n- 冷啟動提速',
  };

  // Simplified Chinese variants negotiate to zh-CN.
  assert.equal(resolveLocalizedHighlights(english, localized, 'zh-CN'), localized['zh-CN']);
  assert.equal(resolveLocalizedHighlights(english, localized, 'zh-Hans-CN'), localized['zh-CN']);
  assert.equal(resolveLocalizedHighlights(english, localized, 'zh_CN'), localized['zh-CN']);
  assert.equal(resolveLocalizedHighlights(english, localized, 'zh'), localized['zh-CN']);

  // Hong Kong Traditional Chinese falls back to zh-TW when zh-HK is absent.
  assert.equal(resolveLocalizedHighlights(english, localized, 'zh-HK'), localized['zh-TW']);

  // Traditional Chinese without zh-TW falls back to English rather than crossing into Simplified.
  assert.equal(
    resolveLocalizedHighlights(english, { 'zh-CN': localized['zh-CN'] }, 'zh-TW'),
    english,
  );

  // English, unmatched locales, empty localized entries, and legacy payloads fall back to English.
  assert.equal(resolveLocalizedHighlights(english, localized, 'en'), english);
  assert.equal(resolveLocalizedHighlights(english, localized, 'en-US'), english);
  assert.equal(resolveLocalizedHighlights(english, localized, 'ja-JP'), english);
  assert.equal(resolveLocalizedHighlights(english, { 'zh-CN': '   ' }, 'zh-CN'), english);
  assert.equal(resolveLocalizedHighlights(english, null, 'zh-CN'), english);
  assert.equal(resolveLocalizedHighlights(english, undefined, 'zh-CN'), english);
  assert.equal(resolveLocalizedHighlights(english, localized, undefined), english);

  // Case/underscore variations in manifest map keys still resolve.
  assert.equal(
    resolveLocalizedHighlights(english, { zh_cn: '- 规范化键命中' }, 'zh-CN'),
    '- 规范化键命中',
  );
});

test('extractPreUpdateHighlights and resolveWhatsNewNotes apply locale selection for pre-update and post-update flows', () => {
  const available = {
    highlights: '### Highlights\n\n- Faster startup\n- Better diff copy',
    highlightsLocalized: {
      'zh-CN': '### 更新亮点\n\n- 启动更快\n- 优化差异复制体验',
    },
  };
  assert.deepEqual(extractPreUpdateHighlights(available, 2, 'zh-CN'), [
    '启动更快',
    '优化差异复制体验',
  ]);
  assert.deepEqual(extractPreUpdateHighlights(available, 2, 'zh-Hans'), [
    '启动更快',
    '优化差异复制体验',
  ]);
  assert.deepEqual(extractPreUpdateHighlights(available, 2, 'en-US'), [
    'Faster startup',
    'Better diff copy',
  ]);
  assert.deepEqual(extractPreUpdateHighlights(available, 2, 'fr-FR'), [
    'Faster startup',
    'Better diff copy',
  ]);

  const whatsNewSnap = {
    notes: '### Highlights\n\n- Faster startup',
    highlightsLocalized: {
      'zh-CN': '### 更新亮点\n\n- 启动更快',
    },
  };
  assert.equal(resolveWhatsNewNotes(whatsNewSnap, 'zh-CN'), '### 更新亮点\n\n- 启动更快');
  assert.equal(resolveWhatsNewNotes(whatsNewSnap, 'ja'), '### Highlights\n\n- Faster startup');
  assert.equal(
    resolveWhatsNewNotes({ notes: '### Highlights\n\n- Legacy only' }, 'zh-CN'),
    '### Highlights\n\n- Legacy only',
  );
  assert.equal(resolveWhatsNewNotes(null, 'zh-CN'), null);
});
