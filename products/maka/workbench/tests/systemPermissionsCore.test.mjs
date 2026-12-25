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
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import {
  offersSystemPermissions,
  parseAutoCopyAppPathPreference,
  permissionBundlePath,
  revealFromLauncher,
} from '../app/systemPermissionsCore.ts';

const denied = { kind: 'failed', permissionDenied: true };
const mac = { os: 'macos', idiom: 'desktop' };

test('System Permissions is offered only for permission failures on a macOS desktop with an opener', () => {
  assert.equal(offersSystemPermissions(denied, mac, true), true);
  assert.equal(offersSystemPermissions(denied, mac, false), false);
  assert.equal(offersSystemPermissions({ kind: 'failed' }, mac, true), false);
  assert.equal(
    offersSystemPermissions({ kind: 'failed', permissionDenied: false }, mac, true),
    false,
  );
  assert.equal(offersSystemPermissions(denied, { os: 'macos', idiom: 'terminal' }, true), false);
  for (const os of ['windows', 'linux', 'web', 'ios'])
    assert.equal(offersSystemPermissions(denied, { os, idiom: 'desktop' }, true), false);
});

test('an upload that has not failed keeps its own status text and offers no permission action', () => {
  for (const kind of ['reading', 'uploading', 'unknown'])
    assert.equal(offersSystemPermissions({ kind, permissionDenied: true }, mac, true), false, kind);
});

test('settings open at once when the launcher is closed', () => {
  const calls = [];
  void revealFromLauncher({ opened: () => false, close: async () => calls.push('close') > 0 }, () =>
    calls.push('reveal'),
  );
  assert.deepEqual(calls, ['reveal']);
});

test('settings wait for the launcher to close, and stay shut if it refuses', async () => {
  for (const [closed, expected] of [
    [true, ['close', 'reveal']],
    [false, ['close']],
  ]) {
    const calls = [];
    const closing = Promise.withResolvers();
    const done = revealFromLauncher(
      {
        opened: () => true,
        close: () => {
          calls.push('close');
          return closing.promise;
        },
      },
      () => calls.push('reveal'),
    );
    await Promise.resolve();
    assert.deepEqual(calls, ['close']);
    closing.resolve(closed);
    await done;
    assert.deepEqual(calls, expected);
  }
});

test('permissionBundlePath exposes only valid local macOS .app bundle paths', () => {
  const desktop = { supported: true, bundlePath: '/Applications/Maka Nightly.app' };
  const localHost = {
    local: true,
    status: { supported: true, bundlePath: '/Applications/Maka Host.app' },
  };
  const remoteHost = {
    local: false,
    status: { supported: true, bundlePath: '/Applications/Remote.app' },
  };

  assert.equal(
    permissionBundlePath('desktop', desktop, localHost),
    '/Applications/Maka Nightly.app',
  );
  assert.equal(permissionBundlePath('host', desktop, localHost), '/Applications/Maka Host.app');
  assert.equal(
    permissionBundlePath(
      'desktop',
      { supported: true, bundlePath: '/Applications/Maka.APP' },
      null,
    ),
    '/Applications/Maka.APP',
  );
  assert.equal(permissionBundlePath('host', desktop, remoteHost), null);
  assert.equal(
    permissionBundlePath('host', desktop, {
      local: true,
      status: { supported: false, bundlePath: '/Applications/Maka Host.app' },
    }),
    null,
  );
  assert.equal(
    permissionBundlePath('host', desktop, {
      local: true,
      status: { bundlePath: '/Applications/Maka Host.app' },
    }),
    null,
  );
  assert.equal(
    permissionBundlePath(
      'desktop',
      { supported: false, bundlePath: '/Applications/Maka Nightly.app' },
      localHost,
    ),
    null,
  );

  for (const invalid of [
    null,
    '',
    '   ',
    '/usr/bin/node',
    'C:\\Program Files\\Maka.exe',
    ' /Applications/Maka.app ',
    '/Applications/Maka.app\n',
    '/Applications/Maka\0.app',
    '/Applications/Maka\t.app',
    '/.app',
    '/Applications/.app',
    'Maka.app',
    '/Applications/Maka.app/',
    '/Applications/Maka.app/Contents/MacOS/maka',
  ]) {
    assert.equal(
      permissionBundlePath('desktop', { supported: true, bundlePath: invalid }, null),
      null,
      `desktop invalid: ${JSON.stringify(invalid)}`,
    );
    assert.equal(
      permissionBundlePath('host', desktop, {
        local: true,
        status: { supported: true, bundlePath: invalid },
      }),
      null,
      `host invalid: ${JSON.stringify(invalid)}`,
    );
  }
});

test('auto-copy app path preference defaults to off and rejects corrupt values', () => {
  assert.equal(parseAutoCopyAppPathPreference(null), false);
  assert.equal(parseAutoCopyAppPathPreference(undefined), false);
  assert.equal(parseAutoCopyAppPathPreference(''), false);
  assert.equal(parseAutoCopyAppPathPreference('false'), false);
  assert.equal(parseAutoCopyAppPathPreference('1'), false);
  assert.equal(parseAutoCopyAppPathPreference('yes'), false);
  assert.equal(parseAutoCopyAppPathPreference('true'), true);
});

test('permission guidance names the settings labels each locale actually shows', () => {
  const directory = new URL('../locales/', import.meta.url);
  const read = (file) => JSON.parse(readFileSync(new URL(file, directory), 'utf8'));
  for (const file of readdirSync(directory)) {
    const catalog = file === 'zh-HK.json' ? { ...read('zh-TW.json'), ...read(file) } : read(file);
    for (const label of ['System permissions', 'File access', 'Full disk access'])
      assert.ok(
        catalog['permissionSettings.fileDenied'].includes(catalog[label]),
        `${file}: ${label}`,
      );
    assert.ok(catalog['permissionSettings.filesReadd'].includes(catalog['Full disk access']), file);
    for (const key of [
      'permissionSettings.copyPath',
      'permissionSettings.autoCopyPath',
      'permissionSettings.autoCopyPathDescription',
    ]) {
      assert.equal(typeof catalog[key], 'string', `${file}: ${key}`);
      assert.ok(catalog[key].trim().length > 0, `${file}: ${key}`);
    }
  }
});
