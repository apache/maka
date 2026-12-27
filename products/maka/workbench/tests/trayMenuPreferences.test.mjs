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
  createTrayMenuStore,
  serializeTrayMenuConfig,
  TRAY_MENU_CONFIG_VERSION,
  TRAY_MENU_STORAGE_KEY,
} from '../app/trayMenuCore.ts';

function createMemoryStorage(initial = {}) {
  const data = new Map(Object.entries(initial));
  const writes = [];
  return {
    data,
    writes,
    async getItem(key) {
      return data.has(key) ? data.get(key) : null;
    },
    async setItem(key, value) {
      writes.push({ key, value });
      data.set(key, value);
    },
  };
}

test('persisted changes survive a full store restart', async () => {
  const storage = createMemoryStorage();
  const first = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await first.initialize();

  first.setClickMode('focus');
  first.addItem({ kind: 'tool', key: 'calculator-ui/tool/calc' });
  first.moveItem(0, 1);
  await first.whenIdle();

  const second = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await second.initialize();

  assert.equal(second.ready(), true);
  assert.equal(second.clickMode(), 'focus');
  assert.deepEqual(second.items(), first.items());
});

test('initialize normalizes saved payloads and reports malformed JSON without overwriting disk', async () => {
  const rawWithoutQuit = JSON.stringify({
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: 'focus',
    items: [
      { kind: 'system', id: 'open-maka' },
      { kind: 'tool', key: 'calculator-ui/tool/calc' },
    ],
  });
  const validStorage = createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: rawWithoutQuit });
  const loaded = createTrayMenuStore({ storage: validStorage, os: 'macos', supported: true });
  await loaded.initialize();

  assert.equal(loaded.clickMode(), 'focus');
  assert.deepEqual(loaded.items(), [
    { kind: 'system', id: 'open-maka' },
    { kind: 'tool', key: 'calculator-ui/tool/calc' },
    { kind: 'system', id: 'quit' },
  ]);

  const errors = [];
  const corruptStorage = createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: '{bad json' });
  const fallback = createTrayMenuStore({
    storage: corruptStorage,
    os: 'windows',
    supported: true,
    onError: (op, reason) => errors.push({ op, reason }),
  });
  await fallback.initialize();

  assert.equal(fallback.ready(), true);
  assert.equal(fallback.isDefault(), true);
  assert.equal(errors.length, 1);
  assert.equal(errors[0].op, 'load');
  assert.equal(corruptStorage.writes.length, 0);
});

test('storage load and save errors are reported without crashing or looping', async () => {
  const errors = [];
  let failSave = true;
  const backing = new Map();
  const storage = {
    async getItem() {
      throw new Error('disk read denied');
    },
    async setItem(key, value) {
      if (failSave) throw new Error('disk full');
      backing.set(key, value);
    },
  };

  const store = createTrayMenuStore({
    storage,
    os: 'macos',
    supported: true,
    onError: (op, reason) => errors.push({ op, message: String(reason) }),
  });

  await store.initialize();
  assert.equal(store.ready(), true);
  assert.equal(errors.length, 1);
  assert.equal(errors[0].op, 'load');

  store.setClickMode('focus');
  await store.whenIdle();
  assert.equal(errors.length, 2);
  assert.equal(errors[1].op, 'save');
  assert.equal(store.clickMode(), 'focus');

  // Subsequent writes recover once storage succeeds
  failSave = false;
  store.addItem({ kind: 'system', id: 'maka-baka' });
  await store.whenIdle();
  assert.equal(backing.has(TRAY_MENU_STORAGE_KEY), true);
});

test('unsupported environments skip storage I/O completely', async () => {
  let touched = false;
  const storage = {
    async getItem() {
      touched = true;
      return null;
    },
    async setItem() {
      touched = true;
    },
  };
  const store = createTrayMenuStore({ storage, os: 'web', supported: false });
  assert.equal(store.ready(), true);
  await store.initialize();
  store.setClickMode('menu');
  await store.whenIdle();
  assert.equal(touched, false);
});

test('invalid separator move is a no-op with zero storage writes and preserves restart parity', async () => {
  const initial = serializeTrayMenuConfig({
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: 'menu',
    items: [
      { kind: 'system', id: 'open-maka' },
      { kind: 'separator', id: 'sep-1' },
      { kind: 'system', id: 'quit' },
    ],
  });
  const storage = createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: initial });
  const store = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await store.initialize();

  // Attempt invalid separator moves to index 0 and index 2
  store.moveItem(1, -1);
  store.moveItem(1, 1);
  await store.whenIdle();
  assert.equal(storage.writes.length, 0);

  // Valid swap across divider persists and survives restart intact
  store.moveItem(0, 1);
  await store.whenIdle();
  assert.equal(storage.writes.length, 1);

  const restarted = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await restarted.initialize();
  assert.deepEqual(restarted.items(), store.items());
});

test('quick-launcher clickMode persists across restarts and stays backward-compatible with legacy payloads', async () => {
  // Legacy config missing clickMode falls back to platform default without rewriting
  const legacyPayload = JSON.stringify({
    version: TRAY_MENU_CONFIG_VERSION,
    items: [
      { kind: 'system', id: 'open-maka' },
      { kind: 'system', id: 'quit' },
    ],
  });
  const macLegacy = createTrayMenuStore({
    storage: createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: legacyPayload }),
    os: 'macos',
    supported: true,
  });
  await macLegacy.initialize();
  assert.equal(macLegacy.clickMode(), 'menu');

  const winLegacy = createTrayMenuStore({
    storage: createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: legacyPayload }),
    os: 'windows',
    supported: true,
  });
  await winLegacy.initialize();
  assert.equal(winLegacy.clickMode(), 'focus');

  // Invalid clickMode falls back to platform default
  const invalidModeStorage = createMemoryStorage({
    [TRAY_MENU_STORAGE_KEY]: JSON.stringify({
      version: TRAY_MENU_CONFIG_VERSION,
      clickMode: 'bogus-mode',
      items: [{ kind: 'system', id: 'quit' }],
    }),
  });
  const invalidLoaded = createTrayMenuStore({
    storage: invalidModeStorage,
    os: 'macos',
    supported: true,
  });
  await invalidLoaded.initialize();
  assert.equal(invalidLoaded.clickMode(), 'menu');

  // Switching to quick-launcher and back emits fresh reactive updates and survives restart
  const storage = createMemoryStorage();
  const observedModes = [];
  const store = createTrayMenuStore({
    storage,
    os: 'macos',
    supported: true,
    createCell(initial) {
      let value = initial;
      return {
        get: () => value,
        set(next) {
          value = next;
          if (next && typeof next === 'object' && 'clickMode' in next) {
            observedModes.push(next.clickMode);
          }
        },
      };
    },
  });
  await store.initialize();

  store.setClickMode('quick-launcher');
  store.setClickMode('quick-launcher'); // no-op duplicate
  await store.whenIdle();
  assert.equal(store.clickMode(), 'quick-launcher');
  assert.equal(store.isDefault(), false);
  assert.deepEqual(observedModes, ['quick-launcher']);
  assert.equal(storage.writes.length, 1);

  const reloaded = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await reloaded.initialize();
  assert.equal(reloaded.clickMode(), 'quick-launcher');

  // Resetting restores platform default clickMode
  reloaded.resetDefault();
  await reloaded.whenIdle();
  assert.equal(reloaded.clickMode(), 'menu');
  assert.equal(reloaded.isDefault(), true);
});
