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
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';

const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/composerToolbar.ts', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

function openToolbar(Storage) {
  const module = { exports: {} };
  const signal = (value) =>
    Object.assign(() => value, {
      set(next) {
        value = next;
      },
    });
  runInNewContext(bundle.outputFiles[0].text, {
    module,
    require: () => ({
      Storage,
      signal,
      context: (value) => () => value,
      platform: { idiom: 'desktop' },
    }),
  });
  return module.exports.composerToolbar;
}

test('toolbar edits preserve unread preferences across failures and recovery', async () => {
  const Storage = {};
  const toolbar = openToolbar(Storage);
  const previous = {
    layout: ['model', 'workspace', 'permissions', 'spacer', 'usage', 'context', 'role'],
    contextUsage: 'high',
    usageLimits: false,
    rolePicker: true,
    bakaWorkerPills: 'always',
  };
  let saved = JSON.stringify(previous);
  let readable = false;
  Storage.getItem = async () => {
    if (!readable) throw new Error('storage unavailable');
    return saved;
  };
  Storage.setItem = async (_, value) => {
    saved = value;
  };
  await toolbar.initialize();
  toolbar.setRolePicker(false);
  await toolbar.whenIdle();
  assert.deepEqual(JSON.parse(saved), previous);

  readable = true;
  await toolbar.initialize();
  await toolbar.whenIdle();
  assert.deepEqual(JSON.parse(saved), { ...previous, rolePicker: false });
});

test('a malformed toolbar record is backed up before an explicit edit repairs it', async () => {
  const key = 'composer-toolbar';
  const data = new Map([[key, '{bad']]);
  let backupAllowed = false;
  const toolbar = openToolbar({
    async getItem(key) {
      return data.get(key) ?? null;
    },
    async setItem(k, value) {
      if (k !== key && !backupAllowed) throw new Error('backup unavailable');
      data.set(k, value);
    },
  });
  await toolbar.initialize();
  assert.equal(data.size, 1);
  toolbar.setRolePicker(false);
  await toolbar.whenIdle();
  assert.equal(data.get(key), '{bad');

  backupAllowed = true;
  toolbar.setUsageLimits(false);
  await toolbar.whenIdle();
  assert.equal(data.get('composer-toolbar.invalid'), '{bad');
  assert.equal(JSON.parse(data.get(key)).rolePicker, false);
  assert.equal(JSON.parse(data.get(key)).usageLimits, false);
});
