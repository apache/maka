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
import { parseMarkdownLink } from '../app/markdownLink.ts';
import {
  buildTextViewLinkMenuItems,
  COPY_LINK_URL_MENU_ID,
  DISK_LINK_SCHEMES,
  isCopyableLinkUrl,
  linkFileActions,
  performCopyLink,
  textViewDiskFileMenuItems,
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

const local = { localFolderPicker: true };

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

const desktop = { ...local, openWorkspaceFile: assert.fail };

test('textViewDiskFileMenuItems binds native path/file linkSchemes on desktop without scanning Markdown', () => {
  const labels = { openInDefaultAppLabel: 'External', revealLabel: 'Reveal' };
  const full = textViewDiskFileMenuItems({
    host: desktop,
    idiom: 'desktop',
    sessionId: 's1',
    ...labels,
  });
  assert.deepEqual(full, [
    {
      id: 'openInDefaultApp',
      label: 'External',
      linkOnly: true,
      linkSchemes: [...DISK_LINK_SCHEMES],
    },
    { id: 'reveal', label: 'Reveal', linkOnly: true, linkSchemes: [...DISK_LINK_SCHEMES] },
  ]);

  const revealOnly = textViewDiskFileMenuItems({
    host: local,
    idiom: 'desktop',
    sessionId: 's1',
    ...labels,
  });
  assert.deepEqual(revealOnly, [
    { id: 'reveal', label: 'Reveal', linkOnly: true, linkSchemes: [...DISK_LINK_SCHEMES] },
  ]);

  for (const options of [
    { host: null, idiom: 'desktop', sessionId: 's1', ...labels },
    {
      host: { ...desktop, localFolderPicker: false },
      idiom: 'desktop',
      sessionId: 's1',
      ...labels,
    },
    { host: desktop, idiom: 'terminal', sessionId: 's1', ...labels },
    { host: desktop, idiom: 'phone', sessionId: 's1', ...labels },
    { host: desktop, idiom: 'desktop', sessionId: undefined, ...labels },
    { host: desktop, idiom: 'desktop', sessionId: 's1', streaming: true, ...labels },
    { host: desktop, idiom: 'desktop', sessionId: 's1', canOpen: false, ...labels },
  ]) {
    assert.deepEqual(textViewDiskFileMenuItems(options), []);
  }

  const built = buildTextViewLinkMenuItems({
    openLabel: 'Open',
    copyLabel: 'Copy',
    fileItems: full,
  });
  assert.deepEqual(built, [
    { id: 'openLink', label: 'Open' },
    { id: 'openInDefaultApp', label: 'External', linkOnly: true, linkSchemes: ['path', 'file'] },
    { id: 'reveal', label: 'Reveal', linkOnly: true, linkSchemes: ['path', 'file'] },
    { id: COPY_LINK_URL_MENU_ID, label: 'Copy', linkOnly: true },
  ]);
});

test('explicit directory links only expose reveal action', async () => {
  for (const url of [
    '.',
    '..',
    './docs/.',
    './docs/%2e?x#top',
    './docs/%2E%2e',
    './docs/:10',
    './docs%2F:42:1',
    './docs/',
    'file:///tmp/',
    'C:\\Users\\a\\',
    './docs/?x=1#top',
    'file:///tmp%2F',
  ]) {
    const calls = [];
    const path = { bytesBase64: 'ZG9jcw==' };
    const host = {
      ...desktop,
      query: async (...args) => {
        calls.push(args);
        return path;
      },
      revealWorkspaceFile: async (...args) => {
        calls.push(args);
      },
    };
    const actions = linkFileActions(host, 'desktop', 's', url);
    assert.equal(actions.openInDefaultApp, undefined, url);
    await actions.reveal();
    assert.deepEqual(calls, [
      ['agent', 'resolveFileLink', { sessionId: 's', pathBytes: parseMarkdownLink(url).pathBytes }],
      ['s', path],
    ]);
  }
  assert.equal(
    typeof linkFileActions(desktop, 'desktop', 's', 'file:///tmp/a.txt?q=/').openInDefaultApp,
    'function',
  );
});

test('dotfiles and filenames ending in dots still allow default-app open', () => {
  for (const url of ['./.env', './docs/name.', './docs/name..', './docs/...', './docs/%252e:10']) {
    assert.equal(
      typeof linkFileActions(desktop, 'desktop', 's', url).openInDefaultApp,
      'function',
      url,
    );
  }
});

test('macOS .app bundle links only reveal while non-macOS and .app dotfiles stay openable', async () => {
  for (const url of [
    'file:///Applications/Safari.app',
    'file:///Applications/Safari.APP',
    'file:///Applications/My%20App.app/',
    './build/Maka.app',
    'file:///Applications/Safari.app?x=1#top',
  ]) {
    const calls = [];
    const path = { absolute: '/Applications/Safari.app' };
    const host = {
      ...desktop,
      query: async (...args) => {
        calls.push(args);
        return path;
      },
      revealWorkspaceFile: async (...args) => {
        calls.push(args);
      },
    };
    const actions = linkFileActions(host, 'desktop', 's', url, 'macos');
    assert.equal(actions.openInDefaultApp, undefined, url);
    await actions.reveal();
    assert.deepEqual(calls, [
      ['agent', 'resolveFileLink', { sessionId: 's', pathBytes: parseMarkdownLink(url).pathBytes }],
      ['s', path],
    ]);
  }

  for (const url of ['./.app', 'file:///tmp/.app']) {
    assert.equal(
      typeof linkFileActions(desktop, 'desktop', 's', url, 'macos').openInDefaultApp,
      'function',
      url,
    );
  }

  for (const os of ['linux', 'windows']) {
    assert.equal(
      typeof linkFileActions(desktop, 'desktop', 's', 'file:///tmp/Demo.app', os).openInDefaultApp,
      'function',
      os,
    );
  }
});

test('Markdown decodes path bytes after splitting the query, fragment and line suffix', () => {
  for (const [url, path, line, column, endLine] of [
    ['file://localhost/src/a%23b?raw=1#L12C3-L15', '/src/a#b', 11, 2, 14],
    ['C:\\src\\lib.rs:2:1', 'C:\\src\\lib.rs', 1, 0, null],
    ['Cargo.toml:9', 'Cargo.toml', 8, null, null],
    ['src/文.ts:8#l3:2', 'src/文.ts:8', 2, 1, null],
  ]) {
    assert.deepEqual(parseMarkdownLink(url), {
      kind: 'disk',
      pathBytes: Buffer.from(path).toString('base64'),
      line,
      column,
      endLine,
    });
  }
  assert.equal(parseMarkdownLink('%ff').pathBytes, '/w==');
  assert.deepEqual(parseMarkdownLink('maka://runtime/attachments/id_1-a'), {
    kind: 'attachment',
    id: 'id_1-a',
  });
  assert.deepEqual(parseMarkdownLink('HTTPS://Example.COM:443/a b'), {
    kind: 'remote',
    uri: 'https://example.com/a%20b',
  });
  for (const bad of [
    'attachment:a.b',
    'attachment:foo/bar',
    'javascript:1',
    'file://server/share',
    '%00',
    'https://x/\n',
  ]) {
    assert.throws(() => parseMarkdownLink(bad), Error);
  }
});
