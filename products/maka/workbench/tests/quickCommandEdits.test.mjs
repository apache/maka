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
import { setImmediate } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { runInNewContext } from 'node:vm';
import { build } from 'esbuild';
import * as commands from '../app/quick-commands.ts';

const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../app/QuickCommands.tsx', import.meta.url))],
  format: 'cjs',
  tsconfigRaw: {},
  write: false,
});

function editor(initial) {
  let stored = initial;
  let apply;
  const module = { exports: {} };
  const signal = (value) =>
    Object.assign(() => value, {
      set(next) {
        value = next;
      },
    });
  const mock = {
    ...commands,
    platform: { os: 'macos' },
    signal,
    cleanup() {},
    subscribeQuickToolsExternalApply(listener) {
      apply = listener;
    },
    notifyQuickToolsLocalChange() {},
    Storage: {
      async getItem(key) {
        if (!key.endsWith('.commands')) return null;
        if (stored instanceof Error) throw stored;
        return stored;
      },
      async setItem(_, value) {
        stored = value;
      },
    },
  };
  runInNewContext(bundle.outputFiles[0].text, { module, require: () => mock });
  const owner = module.exports.createCommands(() => false);
  return {
    owner,
    read: () => JSON.parse(stored),
    replace: (raw) => {
      stored = raw;
    },
    apply,
  };
}

test('early command edits preserve good and unreadable entries independently', async () => {
  const mixed = { clipboard: { alias: 'cb' }, bad: { alias: 123 } };
  const { owner, read } = editor(JSON.stringify(mixed));
  owner.choose('notes', { alias: 'cc' });
  await setImmediate();
  assert.equal(owner.choice('clipboard').alias, 'cb');
  assert.equal(owner.choice('bad'), undefined);
  assert.deepEqual(read(), { ...mixed, notes: { alias: 'cc' } });
});

test('a command edit retries a failed read once and uses the recovered choices', async () => {
  const { owner, read, replace } = editor(new Error('unavailable'));
  await setImmediate();
  owner.choose('notes', { alias: 'cc' });
  await setImmediate();
  assert.ok(owner.failure());
  replace(JSON.stringify({ clipboard: { alias: 'cb' } }));
  owner.choose('notes', { alias: 'nn' });
  await setImmediate();
  assert.deepEqual(read(), { clipboard: { alias: 'cb' }, notes: { alias: 'nn' } });
  assert.equal(owner.failure(), null);
});

test('an external command apply supersedes a pending bad read', async () => {
  const { owner, read, apply } = editor('{');
  apply({ commands: { clipboard: { alias: 'cb' } }, launcherShortcut: 'alt+space' });
  owner.choose('notes', { alias: 'cc' });
  await setImmediate();
  assert.deepEqual(read(), { clipboard: { alias: 'cb' }, notes: { alias: 'cc' } });
  assert.equal(owner.failure(), null);
});

test('unrelated external changes cannot discard unreadable entries or legacy choices', async () => {
  const mixed = {
    'quick-library-ui/tool/notes': { alias: 'old' },
    'quick-notes-ui/tool/notes': { shortcut: 123 },
  };
  const { owner, read, apply } = editor(JSON.stringify(mixed));
  await setImmediate();
  apply({ commands: {}, launcherShortcut: 'alt+space' }, new Set(['toolsEnabled']));
  owner.choose('clipboard', { alias: 'cb' });
  await setImmediate();
  assert.deepEqual(read(), { ...mixed, clipboard: { alias: 'cb' } });
});
