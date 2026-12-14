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

test('extractPreUpdateHighlights prefers structured highlights over notes and cleans/caps items', () => {
  assert.deepEqual(
    extractPreUpdateHighlights({
      highlights: [
        '- **Faster** startup	with [links](https://example.com)',
        'Improved `PDF` preview',
        'Improved PDF preview',
        '  ',
        'Third highlight',
        'Fourth highlight should be dropped',
      ],
      notes: '- Fallback note that should not appear',
    }),
    ['Faster startup with links', 'Improved PDF preview', 'Third highlight'],
  );

  assert.deepEqual(
    extractPreUpdateHighlights(
      {
        highlights: [
          '## Highlights',
          '```sh',
          'echo ignored',
          '```',
          '- Markdown highlight one',
          '- Markdown highlight two',
          '- Markdown highlight three',
          '- Markdown highlight four',
        ].join('\n'),
        notes: '- Fallback note',
      },
      3,
    ),
    ['Markdown highlight one', 'Markdown highlight two', 'Markdown highlight three'],
  );
});

test('extractPreUpdateHighlights falls back to summarizeReleaseNotes(notes) when highlights are empty', () => {
  const notes = [
    '## Bug Fixes',
    '- Fixed reconnect spinner',
    '- Improved workspace switching',
    '- Added offline fallback',
    '- Fourth fix',
  ].join('\n');

  assert.deepEqual(extractPreUpdateHighlights({ highlights: null, notes }), [
    'Fixed reconnect spinner',
    'Improved workspace switching',
    'Added offline fallback',
  ]);

  assert.deepEqual(extractPreUpdateHighlights({ highlights: '   ', notes }, 2), [
    'Fixed reconnect spinner',
    'Improved workspace switching',
  ]);

  assert.deepEqual(extractPreUpdateHighlights({ highlights: ['', '  '], notes }, 2), [
    'Fixed reconnect spinner',
    'Improved workspace switching',
  ]);
});

test('extractPreUpdateHighlights returns empty array when all fields are empty and clips overlong lines', () => {
  assert.deepEqual(extractPreUpdateHighlights(null), []);
  assert.deepEqual(extractPreUpdateHighlights(undefined), []);
  assert.deepEqual(extractPreUpdateHighlights({ highlights: null, notes: null }), []);
  assert.deepEqual(extractPreUpdateHighlights({ highlights: '   ', notes: '  \n# Heading  ' }), []);

  const veryLong = 'A'.repeat(160);
  const [clipped] = extractPreUpdateHighlights({ highlights: [veryLong] }, 3, 60);
  assert.ok(clipped);
  assert.ok(clipped.endsWith('…'));
  assert.ok(clipped.length <= 60);
});

test('extractPreUpdateHighlights filters nightly and release boilerplate notes while keeping releaseUrl', () => {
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

  const releaseIncubating = {
    highlights: '',
    notes: 'Apache Maka 0.4.0 (incubating) (abcdef123456)',
    releaseUrl: 'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  };
  assert.deepEqual(extractPreUpdateHighlights(releaseIncubating), []);
  assert.equal(
    extractPreUpdateReleaseUrl(releaseIncubating),
    'https://github.com/apache/maka/releases/tag/v0.4.0-incubating',
  );

  const releaseGraduated = {
    highlights: undefined,
    notes: 'Apache Maka 1.0.0 (abcdef123456)',
  };
  assert.deepEqual(extractPreUpdateHighlights(releaseGraduated), []);

  // Real single-line user notes without boilerplate still fall back cleanly.
  assert.deepEqual(
    extractPreUpdateHighlights({
      highlights: null,
      notes: 'Fixed workspace reconnection when waking from sleep.',
    }),
    ['Fixed workspace reconnection when waking from sleep.'],
  );
});

test('extractPreUpdateHighlights truncates CJK, emoji, flag, and ZWJ clusters without breaking UTF-16', () => {
  const cases = [
    { input: 'a'.repeat(56) + '🚀' + 'b'.repeat(10), expected: 'a'.repeat(56) + '…' },
    { input: 'a'.repeat(55) + '🚀' + 'b'.repeat(10), expected: 'a'.repeat(55) + '🚀…' },
    { input: 'a'.repeat(50) + '👨‍👩‍👧‍👦' + 'b'.repeat(10), expected: 'a'.repeat(50) + '…' },
    { input: 'a'.repeat(55) + '🇨🇳' + 'b'.repeat(10), expected: 'a'.repeat(55) + '…' },
    { input: '中'.repeat(70), expected: '中'.repeat(57) + '…' },
    { input: '🚀'.repeat(40), expected: '🚀'.repeat(28) + '…' },
  ];
  for (const { input, expected } of cases) {
    const [clipped] = extractPreUpdateHighlights({ highlights: [input] }, 3, 60);
    assert.equal(clipped, expected);
    assert.equal(clipped.isWellFormed(), true);
    assert.ok(clipped.length <= 60);
  }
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
