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
  buildTextViewLinkMenuItems,
  COPY_LINK_URL_MENU_ID,
  isCopyableLinkUrl,
  performCopyLink,
} from '../app/linkContextMenuLogic.ts';

test('isCopyableLinkUrl accepts actionable web, custom-scheme, relative, and anchor links', () => {
  for (const url of [
    'https://github.com/apache/maka',
    'http://localhost:3000/docs?q=1#top',
    'mailto:dev@maka.apache.org',
    'tel:+1234567890',
    'maka://session/abc123',
    './README.md',
    '/workspace/src/main.rs',
    'C:/Users/example/file.md',
    '#section-2',
    'https://example.com/?next=javascript:void(0)',
  ]) {
    assert.equal(isCopyableLinkUrl(url), true, `expected copyable: ${url}`);
  }
});

test('isCopyableLinkUrl rejects empty values and dangerous pseudo-protocols including obfuscated variants', () => {
  for (const url of [
    null,
    undefined,
    '',
    '   ',
    '\t\r\n',
    'javascript:alert(1)',
    '  JaVaScRiPt:alert(1)  ',
    'java\tscript:alert(1)',
    'java\nscript:alert(1)',
    '\u0001javascript:void(0)',
    '\x7fjavascript:alert(1)',
    '\x7f\x7f',
    'vbscript:msgbox(1)',
    'VBScript:Execute(1)',
    'data:text/html,<script>alert(1)</script>',
    '  DATA:text/plain;base64,SGVsbG8=',
  ]) {
    assert.equal(isCopyableLinkUrl(url), false, `expected rejected: ${String(url)}`);
  }
});

test('buildTextViewLinkMenuItems composes selection copy, open, and copy actions without hijacking non-link text', () => {
  assert.deepEqual(
    buildTextViewLinkMenuItems({
      openLabel: 'Open link',
      copyLabel: 'Copy link',
    }),
    [
      { id: 'openLink', label: 'Open link' },
      { id: COPY_LINK_URL_MENU_ID, label: 'Copy link', linkOnly: true },
    ],
  );

  assert.deepEqual(
    buildTextViewLinkMenuItems({
      openLabel: 'Open link',
      copyLabel: 'Copy link',
      hasSelection: true,
      copySelectionLabel: 'Copy selection',
    }),
    [
      { id: 'copySelection', label: 'Copy selection', linkOnly: true },
      { id: 'openLink', label: 'Open link' },
      { id: COPY_LINK_URL_MENU_ID, label: 'Copy link', linkOnly: true },
    ],
  );

  assert.deepEqual(
    buildTextViewLinkMenuItems({
      canOpen: false,
      openLabel: 'Open link',
      copyLabel: 'Copy link',
      nativeCopyLabel: 'Copy',
    }),
    [
      { id: 'copy', label: 'Copy', linkOnly: true },
      { id: COPY_LINK_URL_MENU_ID, label: 'Copy link', linkOnly: true },
    ],
  );
});

test('performCopyLink notifies on clipboard success and reports errors without false toast on failure', async () => {
  const written = [];
  let copiedCount = 0;
  const errors = [];

  const ok = await performCopyLink('https://github.com/apache/maka', {
    writeText: async (text) => {
      written.push(text);
    },
    onCopied: () => {
      copiedCount += 1;
    },
    onError: (reason) => {
      errors.push(reason);
    },
  });
  assert.equal(ok, true);
  assert.deepEqual(written, ['https://github.com/apache/maka']);
  assert.equal(copiedCount, 1);
  assert.deepEqual(errors, []);

  const boom = new Error('clipboard unavailable');
  const failed = await performCopyLink('https://example.com/fail', {
    writeText: async () => {
      throw boom;
    },
    onCopied: () => {
      copiedCount += 1;
    },
    onError: (reason) => {
      errors.push(reason);
    },
  });
  assert.equal(failed, false);
  assert.equal(copiedCount, 1, 'clipboard failure must not trigger success notification');
  assert.deepEqual(errors, [boom]);

  const rejected = await performCopyLink('javascript:alert(1)', {
    writeText: async () => {
      throw new Error('should never write unsafe link');
    },
    onCopied: () => {
      copiedCount += 1;
    },
    onError: (reason) => {
      errors.push(reason);
    },
  });
  assert.equal(rejected, false);
  assert.equal(copiedCount, 1);
  assert.deepEqual(errors, [boom]);
});
