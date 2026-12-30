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
  SIDEBAR_PREFERENCES_STORAGE_KEY,
  loadSidebarPreferencesFromStorage,
} from '../app/sidebarPreferencesCore.ts';
import {
  COMPOSER_HINTS_STORAGE_KEY,
  createCapabilityHintStore,
} from '../app/composerCapabilityHints.ts';
import { migrateChoices } from '../app/quick-commands.ts';
import { createUsagePersistence, migrateUsage, parseUsage } from '../app/quick-results.ts';

function makeMemoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const writes = [];
  return {
    data,
    writes,
    async getItem(key) {
      return data.has(key) ? data.get(key) : null;
    },
    async setItem(key, value) {
      writes.push([key, value]);
      data.set(key, value);
    },
  };
}

test('sidebar preferences retain grouping when retiring shortcuts and migrate only once', async () => {
  const storage = makeMemoryStorage({
    [SIDEBAR_PREFERENCES_STORAGE_KEY]: JSON.stringify({
      pinnedFeatures: ['bot', 'rooms', 'baka'],
      sortMode: 'time',
    }),
  });
  const expected = { sortMode: 'time', conversationsCollapsed: false };
  assert.deepEqual(await loadSidebarPreferencesFromStorage(storage), expected);
  assert.deepEqual(await loadSidebarPreferencesFromStorage(storage), expected);
  assert.deepEqual(storage.writes, [[SIDEBAR_PREFERENCES_STORAGE_KEY, JSON.stringify(expected)]]);
});

test('sidebar preferences restore a collapsed conversation section independently of grouping', async () => {
  const storage = makeMemoryStorage({
    [SIDEBAR_PREFERENCES_STORAGE_KEY]: '{"sortMode":"group","conversationsCollapsed":true}',
  });
  assert.deepEqual(await loadSidebarPreferencesFromStorage(storage), {
    sortMode: 'group',
    conversationsCollapsed: true,
  });
  assert.equal(storage.writes.length, 0);
  assert.deepEqual(await loadSidebarPreferencesFromStorage(makeMemoryStorage()), {
    sortMode: 'project',
    conversationsCollapsed: false,
  });
});

test('sidebar preferences repair empty or malformed JSON once', async () => {
  const expected = { sortMode: 'project', conversationsCollapsed: false };
  for (const raw of ['', '  ', '{"sortMode":"time"']) {
    const storage = makeMemoryStorage({ [SIDEBAR_PREFERENCES_STORAGE_KEY]: raw });
    assert.deepEqual(await loadSidebarPreferencesFromStorage(storage), expected);
    assert.deepEqual(await loadSidebarPreferencesFromStorage(storage), expected);
    assert.deepEqual(storage.writes, [[SIDEBAR_PREFERENCES_STORAGE_KEY, JSON.stringify(expected)]]);
  }
});

test('sidebar preferences propagate storage failures without overwriting unread data', async () => {
  const storage = makeMemoryStorage({ [SIDEBAR_PREFERENCES_STORAGE_KEY]: '{' });
  const readError = new SyntaxError('Storage read failed');
  await assert.rejects(
    loadSidebarPreferencesFromStorage({
      ...storage,
      async getItem() {
        throw readError;
      },
    }),
    (error) => error === readError,
  );
  assert.equal(storage.writes.length, 0);
  const writeError = new Error('Storage write failed');
  await assert.rejects(
    loadSidebarPreferencesFromStorage({
      ...storage,
      async setItem() {
        throw writeError;
      },
    }),
    (error) => error === writeError,
  );
});

test('composerCapabilityHints migrates legacy makabot.* dismissed IDs to makabaka.*, deduplicates, preserves workspace hints, and writes back once', async () => {
  const storage = makeMemoryStorage({
    [COMPOSER_HINTS_STORAGE_KEY]: JSON.stringify({
      dismissed: [
        'makabot.channels',
        'makabot.schedule',
        'makabot.quickTools',
        'makabot.notes',
        'makabaka.notes',
        'workspace.overview',
      ],
    }),
  });

  const store = createCapabilityHintStore(storage);
  await store.ready();

  // All 4 makabaka hints are already retired, so pick returns null.
  assert.equal(
    store.pick('makabaka', 'seed-1', (key) => key),
    null,
  );
  // Persisted storage was rewritten in place with deduplicated makabaka.* + workspace.overview.
  assert.equal(storage.writes.length, 1);
  const saved = JSON.parse(storage.data.get(COMPOSER_HINTS_STORAGE_KEY));
  assert.deepEqual(
    new Set(saved.dismissed),
    new Set([
      'makabaka.channels',
      'makabaka.schedule',
      'makabaka.quickTools',
      'makabaka.notes',
      'workspace.overview',
    ]),
  );
  assert.equal(saved.dismissed.length, 5);

  // Second load does not write again.
  const store2 = createCapabilityHintStore(storage);
  await store2.ready();
  assert.equal(storage.writes.length, 1);
});

test('quick-commands migrateChoices merges shortcut and alias per field when legacy and current keys coexist', () => {
  // Current has alias only, legacy has shortcut and older alias -> keep current alias, inherit legacy shortcut.
  const merged = migrateChoices({
    'quick-chat-ui/tool/bot': { shortcut: 'Cmd+Shift+B', alias: 'bt' },
    'quick-chat-ui/tool/baka': { alias: 'bk' },
  });
  assert.equal(merged.migrated, true);
  assert.deepEqual(merged.value, {
    'quick-chat-ui/tool/baka': { shortcut: 'Cmd+Shift+B', alias: 'bk' },
  });

  // Current has shortcut only, legacy has alias only -> combine both fields.
  const combined = migrateChoices({
    'conversations-ui/quickConversations/bot': { alias: 'chat' },
    'quick-chat-ui/tool/baka': { shortcut: 'Cmd+Option+B' },
  });
  assert.equal(combined.migrated, true);
  assert.deepEqual(combined.value, {
    'quick-chat-ui/tool/baka': { shortcut: 'Cmd+Option+B', alias: 'chat' },
  });

  // When both set the same field, current wins.
  const conflict = migrateChoices({
    'maka.quick-chat/bot': { shortcut: 'Cmd+1', alias: 'old' },
    'maka.quick-chat/baka': { shortcut: 'Cmd+2', alias: 'new' },
  });
  assert.equal(conflict.migrated, true);
  assert.deepEqual(conflict.value, {
    'maka.quick-chat/baka': { shortcut: 'Cmd+2', alias: 'new' },
  });
});

test('quick-results parseUsage and migrateUsage drop corrupted entries without contaminating valid counts or producing string concatenation', () => {
  const raw = JSON.stringify({
    'quick-chat-ui/tool/bot': { uses: '5', lastUsed: 100 },
    'quick-chat-ui/tool/baka': { uses: 3, lastUsed: 200 },
    'maka.quick-chat/bot': null,
    'maka.quick-chat/baka': { uses: 4, lastUsed: 300 },
    'bad-negative': { uses: -2, lastUsed: 100 },
    'bad-float': { uses: 1.5, lastUsed: 100 },
    'bad-lastUsed': { uses: 2, lastUsed: 'now' },
    'valid-other': { uses: 7, lastUsed: 400, apps: { 'com.apple.Safari': 2, bad: 'x' } },
  });

  const parsed = parseUsage(raw);
  assert.equal(Object.hasOwn(parsed, 'quick-chat-ui/tool/bot'), false);
  assert.equal(Object.hasOwn(parsed, 'maka.quick-chat/bot'), false);
  assert.equal(Object.hasOwn(parsed, 'bad-negative'), false);
  assert.equal(Object.hasOwn(parsed, 'bad-float'), false);
  assert.equal(Object.hasOwn(parsed, 'bad-lastUsed'), false);
  assert.deepEqual(parsed['quick-chat-ui/tool/baka'], { uses: 3, lastUsed: 200 });
  assert.deepEqual(parsed['valid-other'], {
    uses: 7,
    lastUsed: 400,
    apps: { 'com.apple.Safari': 2 },
  });

  // Even when migrateUsage is called directly with unvalidated corrupted legacy payloads, it must not produce "53" or NaN/null.
  const direct = migrateUsage({
    'quick-chat-ui/tool/bot': { uses: '5', lastUsed: 100 },
    'quick-chat-ui/tool/baka': { uses: 3, lastUsed: 200 },
    'maka.quick-chat/bot': null,
  });
  assert.equal(direct.migrated, true);
  assert.deepEqual(direct.value, {
    'quick-chat-ui/tool/baka': { uses: 3, lastUsed: 200 },
  });
});

test('createUsagePersistence never overwrites persisted disk history after a storage read failure', async () => {
  const writes = [];
  const errors = [];
  let latest = {};
  const failingStorage = {
    async getItem() {
      throw new Error('disk temporarily unreadable');
    },
    async setItem(key, value) {
      writes.push([key, value]);
    },
  };

  const persistence = createUsagePersistence({
    storage: failingStorage,
    usageKey: 'maka.quick-launcher.usage',
    onChange(next) {
      latest = next;
    },
    onLoaded() {},
    onError(reason) {
      errors.push(reason);
    },
    now: () => 123456,
  });

  await persistence.ready();
  assert.equal(errors.length, 1);

  // Subsequent record() updates in-memory state for the session, but MUST NOT write to storage.
  persistence.record('quick-chat-ui/tool/baka');
  await persistence.ready();
  assert.equal(latest['quick-chat-ui/tool/baka']?.uses, 1);
  assert.equal(writes.length, 0);
});
