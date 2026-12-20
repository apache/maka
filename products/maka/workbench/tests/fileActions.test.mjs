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
  diskFileActions,
  externalBasename,
  isMacOsAppBundlePath,
  treeFileActions,
} from '../app/fileActions.ts';

const host = {
  localFolderPicker: true,
  revealWorkspaceFile: assert.fail,
  openWorkspaceFile: assert.fail,
};
const file = { id: 'ZmlsZQ==', folder: false };
const folder = { id: 'ZGly', folder: true };

test('tree file actions preserve opaque workspace paths and never launch a directory', async () => {
  const calls = [];
  const desktop = {
    localFolderPicker: true,
    revealWorkspaceFile: async (...args) => {
      calls.push(['reveal', ...args]);
    },
    openWorkspaceFile: async (...args) => {
      calls.push(['open', ...args]);
    },
  };
  const actions = treeFileActions(desktop, 'desktop', () => 's', file);
  await actions.openInDefaultApp();
  await actions.reveal();
  for (const id of [folder.id, 'dir:' + folder.id]) {
    const directory = treeFileActions(desktop, 'desktop', () => 's', { ...folder, id });
    assert.equal(directory.openInDefaultApp, undefined);
    await directory.reveal();
  }
  assert.deepEqual(calls, [
    ['open', 's', { bytesBase64: file.id }],
    ['reveal', 's', { bytesBase64: file.id }],
    ['reveal', 's', { bytesBase64: folder.id }],
    ['reveal', 's', { bytesBase64: folder.id }],
  ]);
});

test('disabled symlinks, unsupported entries, paging rows and inactive trees offer no actions', () => {
  for (const entry of [
    { ...file, disabled: true },
    { ...folder, disabled: true },
    { id: 'more::cursor', folder: false },
  ]) {
    assert.deepEqual(
      treeFileActions(host, 'desktop', () => 's', entry),
      {},
    );
  }
  assert.deepEqual(
    treeFileActions(host, 'desktop', () => null, file),
    {},
  );
});

test('only disk paths on local desktop get viewer and tree actions, with optional external open', () => {
  for (const [owner, idiom] of [
    [{ ...host, localFolderPicker: false }, 'desktop'],
    [host, 'terminal'],
    [host, 'phone'],
    [host, 'tablet'],
  ]) {
    for (const entry of [file, folder])
      assert.deepEqual(
        treeFileActions(owner, idiom, () => 's', entry),
        {},
      );
    assert.deepEqual(diskFileActions(owner, idiom, 's', { absolute: '/tmp/example' }), {});
  }
  assert.deepEqual(
    diskFileActions(host, 'desktop', 's', { attachment: { kind: 'artifact', id: 'a' } }),
    {},
  );
  const revealOnly = diskFileActions({ ...host, openWorkspaceFile: undefined }, 'desktop', 's', {
    absolute: '/tmp/example',
  });
  assert.equal(typeof revealOnly.reveal, 'function');
  assert.equal(revealOnly.openInDefaultApp, undefined);
});

test('only a local desktop image can copy its original path and version', async () => {
  const copies = [];
  const desktop = {
    ...host,
    copyWorkspaceImage: async (...args) => {
      copies.push(args);
    },
  };
  const image = { imageVersion: 'captured' };
  const path = { bytesBase64: file.id };
  await diskFileActions(desktop, 'desktop', 's', path, image).copyImage();
  assert.deepEqual(copies, [['s', path, 'captured']]);
  assert.equal(diskFileActions(desktop, 'desktop', '', path, image).copyImage, undefined);
  assert.equal(
    diskFileActions(desktop, 'desktop', 's', path, { imageVersion: '' }).copyImage,
    undefined,
  );
  assert.equal(diskFileActions(host, 'desktop', 's', path, image).copyImage, undefined);
  assert.equal(diskFileActions(desktop, 'desktop', 's', path).copyImage, undefined);
  assert.equal(treeFileActions(desktop, 'desktop', () => 's', file).copyImage, undefined);
  for (const idiom of ['terminal', 'phone', 'tablet']) {
    assert.equal(diskFileActions(desktop, idiom, 's', path, image).copyImage, undefined);
  }
  const remote = { ...desktop, localFolderPicker: false };
  const attachment = { attachment: { kind: 'artifact', id: 'a' } };
  assert.equal(diskFileActions(remote, 'desktop', 's', path, image).copyImage, undefined);
  assert.equal(diskFileActions(desktop, 'desktop', 's', attachment, image).copyImage, undefined);
});

test('a tree menu cannot act after deactivation or a session switch', async () => {
  let session = 'source';
  const activeSession = () => session;
  const actions = treeFileActions(host, 'desktop', activeSession, file);
  const directory = treeFileActions(host, 'desktop', activeSession, folder);
  for (const next of [null, 'other']) {
    session = next;
    await actions.openInDefaultApp();
    await actions.reveal();
    await directory.reveal();
  }
});

test('externalBasename strips trailing forward and backward slashes on Windows and POSIX paths', () => {
  assert.equal(externalBasename('C:\\Users\\ELAINA\\proj\\'), 'proj');
  assert.equal(externalBasename('C:\\Users\\ELAINA\\proj\\\\'), 'proj');
  assert.equal(externalBasename('C:\\'), 'C:');
  assert.equal(externalBasename('\\\\server\\share\\'), 'share');
  assert.equal(externalBasename('/Users/dev/proj/'), 'proj');
  assert.equal(externalBasename('/'), '/');
});

test('isMacOsAppBundlePath matches macOS .app bundle paths and ignores dotfiles and non-macOS', () => {
  for (const path of [
    '/Applications/Safari.app',
    '/Applications/Safari.APP',
    '/Applications/My App.App/',
    '/Applications/Safari.app///',
    'Safari.app',
    './build/Maka.app',
    'C:\\Apps\\Demo.app\\',
  ]) {
    assert.equal(isMacOsAppBundlePath(path, 'macos'), true, path);
    assert.equal(isMacOsAppBundlePath(path, 'linux'), false, path);
    assert.equal(isMacOsAppBundlePath(path, 'windows'), false, path);
    assert.equal(isMacOsAppBundlePath(path, 'web'), false, path);
  }
  for (const path of [
    '',
    '/',
    '.app',
    '/tmp/.app',
    '/tmp/.app/',
    'C:\\Users\\a\\.app',
    '/Applications/Safari.app/Contents/Info.plist',
    '/tmp/archive.app.zip',
    '/tmp/myapp',
  ]) {
    assert.equal(isMacOsAppBundlePath(path, 'macos'), false, path);
  }
});
