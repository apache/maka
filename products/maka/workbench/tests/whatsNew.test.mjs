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
  extractPreUpdateHighlights,
  extractPreUpdateReleaseUrl,
  openSafeWhatsNewUrl,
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

test('extractPreUpdateHighlights ignores notes when highlights is absent or empty while keeping releaseUrl', () => {
  const nightly = {
    highlights: null,
    notes:
      'Unofficial developer nightly build 0.3.0-nightly.20261211.82 (abcdef123456). Not an official Apache Software Foundation release.',
    releaseUrl: 'https://github.com/apache/maka/releases/tag/nightly',
  };
  assert.deepEqual(extractPreUpdateHighlights(nightly), []);
  assert.equal(
    extractPreUpdateReleaseUrl(nightly),
    'https://github.com/apache/maka/releases/tag/nightly',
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

test('extractPreUpdateReleaseUrl allows safe https URLs and filters unsafe schemes', () => {
  assert.equal(
    extractPreUpdateReleaseUrl({
      releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
    }),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );
  assert.equal(extractPreUpdateReleaseUrl({ releaseUrl: 'http://github.com/apache/maka' }), null);
  assert.equal(extractPreUpdateReleaseUrl({ releaseUrl: 'javascript:alert(1)' }), null);
  assert.equal(extractPreUpdateReleaseUrl({ releaseUrl: 'file:///tmp/notes.md' }), null);
  assert.equal(extractPreUpdateReleaseUrl({ releaseUrl: null }), null);
  assert.equal(extractPreUpdateReleaseUrl(undefined), null);
});
