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
  createLinkContextMenuSession,
  isCopyableLinkUrl,
  performCopyLink,
} from '../app/linkContextMenuLogic.ts';

test('isCopyableLinkUrl accepts any non-empty link target and rejects empty or whitespace-only values', () => {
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
  ]) {
    assert.equal(isCopyableLinkUrl(url), true, `expected copyable: ${url}`);
  }

  for (const url of [null, undefined, '', '   ', '\t\r\n']) {
    assert.equal(isCopyableLinkUrl(url), false, `expected rejected: ${String(url)}`);
  }
});

test('buildTextViewLinkMenuItems composes selection copy, open, and link-only copy actions', () => {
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
    }),
    [{ id: COPY_LINK_URL_MENU_ID, label: 'Copy link', linkOnly: true }],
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

  const blank = await performCopyLink('   ', {
    writeText: async () => {
      throw new Error('should never write blank link');
    },
    onCopied: () => {
      copiedCount += 1;
    },
    onError: (reason) => {
      errors.push(reason);
    },
  });
  assert.equal(blank, false);
  assert.equal(copiedCount, 1);
  assert.deepEqual(errors, [boom]);
});

test('createLinkContextMenuSession latches selection at menu open so clearing selection mid-menu still copies it', async () => {
  let liveSelection = 'latched passage';
  const written = [];
  let copiedLinks = 0;
  const errors = [];

  const session = createLinkContextMenuSession({
    openLabel: () => 'Open link',
    copyLabel: () => 'Copy link',
    copySelectionLabel: () => 'Copy selection',
    readSelection: () => liveSelection,
    writeText: async (text) => {
      written.push(text);
    },
    onLinkCopied: () => {
      copiedLinks += 1;
    },
    onError: (reason) => {
      errors.push(reason);
    },
  });

  // Menu opens while selection is active: includes Copy selection and latches the passage.
  assert.deepEqual(
    session.items().map((item) => item.id),
    ['copySelection', 'openLink', COPY_LINK_URL_MENU_ID],
  );

  // Selection clears before user clicks the menu item (e.g. blur or message update).
  liveSelection = null;
  session.onSelect({ id: 'copySelection', url: 'https://example.com' });
  await Promise.resolve();
  assert.deepEqual(written, ['latched passage']);
  assert.equal(copiedLinks, 0);
  assert.deepEqual(errors, []);

  // Subsequent open with no selection omits Copy selection and does not reuse stale latch.
  assert.deepEqual(
    session.items().map((item) => item.id),
    ['openLink', COPY_LINK_URL_MENU_ID],
  );
  session.onSelect({ id: 'copySelection', url: 'https://example.com' });
  await Promise.resolve();
  assert.deepEqual(written, ['latched passage']);
});
