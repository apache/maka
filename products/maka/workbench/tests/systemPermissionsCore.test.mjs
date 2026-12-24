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
import { offersSystemPermissions } from '../app/systemPermissionsCore.ts';

const denied = { permissionDenied: true };
const mac = { os: 'macos', idiom: 'desktop' };

test('System Permissions is offered only for permission failures on a macOS desktop with an opener', () => {
  assert.equal(offersSystemPermissions(denied, mac, true), true);
  assert.equal(offersSystemPermissions(denied, mac, false), false);
  assert.equal(offersSystemPermissions({}, mac, true), false);
  assert.equal(offersSystemPermissions({ permissionDenied: false }, mac, true), false);
  assert.equal(offersSystemPermissions(denied, { os: 'macos', idiom: 'terminal' }, true), false);
  for (const os of ['windows', 'linux', 'web', 'ios'])
    assert.equal(offersSystemPermissions(denied, { os, idiom: 'desktop' }, true), false);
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
  }
});
