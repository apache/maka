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
import { parseMarkdownLink } from '../../web-nsh/src/lib/markdownLink.ts';
import {
  buildTextViewLinkMenuItems,
  COPY_LINK_URL_MENU_ID,
  isCopyableLinkUrl,
  DISK_LINK_NODE,
  linkFileActions,
  partitionLinkMenus,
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

const local = { localFolderPicker: true, markdownLink: parseMarkdownLink };

test('only local desktop disk links can offer file actions', () => {
  for (const url of [
    null,
    '',
    '  ',
    '#anchor',
    '?query',
    'https://example.org/archive.zip',
    'http://localhost/file:///foo',
    'file://remote/home/file',
    'file:////server/share',
    'file:///bad%00path',
    'attachment:abc',
    'maka://runtime/attachments/abc',
    'maka://session/abc',
    'mailto:user@example.com',
    'javascript:1',
    '//example.org/path',
  ]) {
    assert.deepEqual(linkFileActions(local, 'desktop', 's', url), {}, String(url));
  }
  for (const [host, idiom, session] of [
    [null, 'desktop', 's'],
    [{ ...local, localFolderPicker: false }, 'desktop', 's'],
    [local, 'terminal', 's'],
    [local, 'phone', 's'],
    [local, 'desktop', undefined],
  ]) {
    assert.deepEqual(linkFileActions(host, idiom, session, 'file:///tmp/item'), {});
  }
  const actions = linkFileActions(local, 'desktop', 's', './file.txt');
  assert.equal(typeof actions.reveal, 'function');
  assert.equal(actions.openInDefaultApp, undefined);
});

test('menu selection resolves exact native path bytes in the source session before handing off', async () => {
  for (const [url, path] of [
    ['file:///tmp/a%20b%23c.jpg#L4', '/tmp/a b#c.jpg'],
    ['file://localhost/home/report.pdf?download=1', '/home/report.pdf'],
    ['src/main.ts:20:1', 'src/main.ts'],
    ['/tmp/local', '/tmp/local'],
    ['C:\\Users\\a\\photo.png', 'C:\\Users\\a\\photo.png'],
  ]) {
    const target = { bytesBase64: 'opaque' };
    const calls = [];
    const host = {
      ...local,
      query: async (...args) => {
        calls.push(args);
        return target;
      },
      openWorkspaceFile: async (...args) => calls.push(['open', ...args]),
      revealWorkspaceFile: async (...args) => calls.push(['reveal', ...args]),
    };
    const actions = linkFileActions(host, 'desktop', 'source', url);
    assert.deepEqual(calls, []);
    await actions.openInDefaultApp();
    await actions.reveal();
    const query = [
      'agent',
      'resolveFileLink',
      { sessionId: 'source', pathBytes: Buffer.from(path).toString('base64') },
    ];
    assert.deepEqual(calls, [
      query,
      ['open', 'source', target],
      query,
      ['reveal', 'source', target],
    ]);
  }
});

test('resolution failures never fall back to a raw path or an OS URL handler', async () => {
  const denied = new Error('files_private');
  const actions = linkFileActions(
    {
      ...local,
      query: async () => {
        throw denied;
      },
      openWorkspaceFile: assert.fail,
      revealWorkspaceFile: assert.fail,
    },
    'desktop',
    's',
    'file:///denied',
  );
  await assert.rejects(actions.reveal(), denied);
  await assert.rejects(actions.openInDefaultApp(), denied);
});

test('disk menu items are link-only and disappear when link opening is disabled', () => {
  const options = {
    openLabel: 'Open',
    copyLabel: 'Copy',
    hasSelection: true,
    copySelectionLabel: 'Selection',
    fileItems: [
      { id: 'openInDefaultApp', label: 'External' },
      { id: 'reveal', label: 'Reveal' },
    ],
  };
  const items = buildTextViewLinkMenuItems(options);
  assert.deepEqual(
    items.map((item) => item.id),
    ['copySelection', 'openLink', 'openInDefaultApp', 'reveal', COPY_LINK_URL_MENU_ID],
  );
  assert.ok(items.slice(2, 4).every((item) => item.linkOnly));
  assert.deepEqual(
    buildTextViewLinkMenuItems({ ...options, canOpen: false }).map((item) => item.id),
    ['copySelection', COPY_LINK_URL_MENU_ID],
  );
});

test('mixed Markdown keeps HTTP and attachment menus separate from nested disk links', () => {
  const link = (url) => ({ type: 'link', url, content: [{ type: 'code', code: 'source' }] });
  const web = link('https://example.org');
  const disk = link('file:///tmp/example');
  const attachment = link('attachment:abc');
  const paragraph = (content) => ({ type: 'paragraph', content });
  const files = { blocks: [paragraph([disk, link('./report.csv')])] };
  assert.equal(partitionLinkMenus(files, local), 'disk');
  assert.equal(files.blocks[0].content[0], disk);
  assert.equal(partitionLinkMenus({ blocks: [paragraph([web, attachment])] }, local), 'ordinary');
  const cell = { content: [disk] };
  const nested = { type: 'strong', content: [disk] };
  const mixed = {
    blocks: [paragraph([web, nested]), { type: 'table', head: [], rows: [[cell]] }],
    footnotes: [{ children: [paragraph([attachment])] }],
  };
  assert.equal(partitionLinkMenus(mixed, local), 'mixed');
  assert.equal(mixed.blocks[0].content[0], web);
  assert.equal(mixed.footnotes[0].children[0].content[0], attachment);
  for (const item of [nested, cell]) {
    assert.deepEqual(item.content, [{ type: 'custom', name: DISK_LINK_NODE, content: [disk] }]);
  }
});
