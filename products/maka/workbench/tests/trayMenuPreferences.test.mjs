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

test('clickMode change before initial load resolves preserves loaded items and serializes merged state', async () => {
  const savedPayload = serializeTrayMenuConfig({
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: 'menu',
    items: [
      { kind: 'system', id: 'open-maka' },
      { kind: 'tool', key: 'calculator-ui/tool/calc' },
      { kind: 'system', id: 'quit' },
    ],
  });

  let releaseLoad;
  const loadGate = new Promise((resolve) => {
    releaseLoad = resolve;
  });
  const backing = new Map([[TRAY_MENU_STORAGE_KEY, savedPayload]]);
  const writes = [];
  const storage = {
    async getItem(key) {
      await loadGate;
      return backing.get(key) ?? null;
    },
    async setItem(key, value) {
      writes.push(value);
      backing.set(key, value);
    },
  };

  const store = createTrayMenuStore({ storage, os: 'macos', supported: true });
  const initPromise = store.initialize();

  // Mutate clickMode while initial Storage.getItem is still in flight
  store.setClickMode('focus');
  assert.equal(writes.length, 0);

  releaseLoad();
  await initPromise;
  await store.whenIdle();

  assert.equal(store.clickMode(), 'focus');
  assert.deepEqual(store.items(), [
    { kind: 'system', id: 'open-maka' },
    { kind: 'tool', key: 'calculator-ui/tool/calc' },
    { kind: 'system', id: 'quit' },
  ]);

  // Verify disk holds merged state, never clobbered with default items
  const restarted = createTrayMenuStore({
    storage: createMemoryStorage({ [TRAY_MENU_STORAGE_KEY]: backing.get(TRAY_MENU_STORAGE_KEY) }),
    os: 'macos',
    supported: true,
  });
  await restarted.initialize();
  assert.equal(restarted.clickMode(), 'focus');
  assert.deepEqual(restarted.items(), store.items());
});

test('items change before initial load resolves preserves loaded clickMode', async () => {
  const savedPayload = serializeTrayMenuConfig({
    version: TRAY_MENU_CONFIG_VERSION,
    clickMode: 'menu',
    items: [{ kind: 'system', id: 'quit' }],
  });

  let releaseLoad;
  const loadGate = new Promise((resolve) => {
    releaseLoad = resolve;
  });
  const backing = new Map([[TRAY_MENU_STORAGE_KEY, savedPayload]]);
  const storage = {
    async getItem(key) {
      await loadGate;
      return backing.get(key) ?? null;
    },
    async setItem(key, value) {
      backing.set(key, value);
    },
  };

  const store = createTrayMenuStore({ storage, os: 'windows', supported: true });
  const initPromise = store.initialize();

  store.addItem({ kind: 'tool', key: 'symbols-ui/tool/symbols' });
  releaseLoad();
  await initPromise;
  await store.whenIdle();

  assert.equal(store.clickMode(), 'menu');
  assert.equal(
    store.items().some((e) => e.kind === 'tool' && e.key === 'symbols-ui/tool/symbols'),
    true,
  );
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
  store.addItem({ kind: 'system', id: 'maka-bot' });
  await store.whenIdle();
  assert.equal(backing.has(TRAY_MENU_STORAGE_KEY), true);
});

test('mutations always emit fresh object and array references for reactive signals', async () => {
  const storage = createMemoryStorage();
  const emitted = [];
  const store = createTrayMenuStore({
    storage,
    os: 'macos',
    supported: true,
    createCell(initial) {
      let value = initial;
      return {
        get: () => value,
        set(next) {
          if (typeof next === 'object' && next !== null) emitted.push(next);
          value = next;
        },
      };
    },
  });
  await store.initialize();

  const before = store.config();
  store.setClickMode('focus');
  const afterMode = store.config();
  assert.notEqual(before, afterMode);
  assert.notEqual(before.items, afterMode.items);

  store.addItem({ kind: 'system', id: 'maka-bot' });
  const afterAdd = store.config();
  assert.notEqual(afterMode, afterAdd);
  assert.notEqual(afterMode.items, afterAdd.items);
  assert.ok(emitted.length >= 2);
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
