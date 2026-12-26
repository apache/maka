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
  createInputSourceStore,
  DEFAULT_INPUT_SOURCE_MODE,
  INPUT_SOURCE_STORAGE_KEYS,
  parseInputSourceMode,
  supportsInputSourceSwitching,
} from '../app/inputSourceCore.ts';

function memoryStorage(initial = {}) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      map.set(key, value);
    },
  };
}

function cell(initial) {
  let value = initial;
  return {
    get: () => value,
    set: (next) => {
      value = next;
    },
  };
}

test('parseInputSourceMode falls back to keep for missing or unknown values', () => {
  assert.equal(parseInputSourceMode(null), DEFAULT_INPUT_SOURCE_MODE);
  assert.equal(parseInputSourceMode(undefined), 'keep');
  assert.equal(parseInputSourceMode(''), 'keep');
  assert.equal(parseInputSourceMode('japanese'), 'keep');
  assert.equal(parseInputSourceMode('keep'), 'keep');
  assert.equal(parseInputSourceMode('english'), 'english');
  assert.equal(parseInputSourceMode('chinese'), 'chinese');
});

test('supportsInputSourceSwitching enables only macOS desktop GUI', () => {
  assert.equal(supportsInputSourceSwitching('macos', true, 'desktop'), true);
  assert.equal(supportsInputSourceSwitching('macos', true, 'terminal'), false);
  assert.equal(supportsInputSourceSwitching('windows', true, 'desktop'), false);
  assert.equal(supportsInputSourceSwitching('linux', true, 'desktop'), false);
  assert.equal(supportsInputSourceSwitching('ios', false, 'phone'), false);
  assert.equal(supportsInputSourceSwitching('web', false, 'desktop'), false);
});

test('store defaults to keep with zero native events and persists independent modes', async () => {
  const storage = memoryStorage();
  const events = [];
  let quickLocalChanges = 0;
  const store = createInputSourceStore({
    storage,
    supported: true,
    createCell: cell,
    dispatchEvent: (event) => {
      events.push(event);
    },
    onQuickLauncherLocalChange: () => {
      quickLocalChanges += 1;
    },
  });

  await store.initialize();
  assert.equal(store.mainWindow(), 'keep');
  assert.equal(store.quickLauncher(), 'keep');

  // Default keep modes emit zero native events.
  store.onMainWindowFocus();
  store.onMainWindowBlur();
  store.onQuickLauncherOpen();
  store.onQuickLauncherFocus();
  store.onQuickLauncherClose();
  assert.deepEqual(events, []);

  // Configure Quick Launcher to English while keeping Main Window unchanged.
  await store.setQuickLauncher('english');
  assert.equal(store.quickLauncher(), 'english');
  assert.equal(store.mainWindow(), 'keep');
  assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS.quickLauncher), 'english');
  assert.equal(quickLocalChanges, 1);

  store.onQuickLauncherOpen();
  store.onQuickLauncherFocus();
  store.onQuickLauncherClose();
  assert.deepEqual(events, [
    { kind: 'quick_launcher_opened', mode: 'english' },
    { kind: 'quick_launcher_focused', mode: 'english' },
    { kind: 'quick_launcher_closed', mainWindowMode: 'keep' },
  ]);

  // Configure Main Window to Chinese independently.
  await store.setMainWindow('chinese');
  assert.equal(store.mainWindow(), 'chinese');
  assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS.mainWindow), 'chinese');
  assert.equal(quickLocalChanges, 1);

  store.onMainWindowFocus();
  store.onMainWindowBlur();
  assert.deepEqual(events.slice(3), [
    { kind: 'main_window_focused', mode: 'chinese' },
    { kind: 'main_window_blurred' },
  ]);

  // External apply updates quickLauncher without triggering a local-change loop.
  store.syncQuickLauncherFromExternal('keep');
  assert.equal(store.quickLauncher(), 'keep');
  assert.equal(quickLocalChanges, 1);
});

test('a launcher close and main focus in either order hand off before restoring', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const events = [];
  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    dispatchEvent: (event) => events.push(event.kind),
  });
  await store.setMainWindow('english');
  await store.setQuickLauncher('english');

  for (const sequence of [
    [store.onQuickLauncherClose, store.onMainWindowFocus],
    [store.onMainWindowFocus, store.onQuickLauncherClose],
  ]) {
    store.onQuickLauncherOpen();
    for (const action of sequence) action();
    t.mock.timers.runAll();
    assert.deepEqual(events, [
      'quick_launcher_opened',
      'main_window_focused',
      'quick_launcher_closed',
    ]);
    store.onMainWindowBlur();
    events.length = 0;
  }

  store.onQuickLauncherOpen();
  store.onQuickLauncherClose();
  t.mock.timers.runAll();
  assert.deepEqual(events, ['quick_launcher_opened', 'quick_launcher_closed']);

  events.length = 0;
  store.onQuickLauncherOpen();
  store.onQuickLauncherClose();
  store.onQuickLauncherOpen();
  t.mock.timers.runAll();
  assert.deepEqual(events, [
    'quick_launcher_opened',
    'quick_launcher_closed',
    'quick_launcher_opened',
  ]);
});

test('store does not overwrite user edits made before initialize resolves', async () => {
  let resolveGet;
  const storage = {
    async getItem(key) {
      if (key === INPUT_SOURCE_STORAGE_KEYS.quickLauncher) {
        return new Promise((resolve) => {
          resolveGet = resolve;
        });
      }
      return 'chinese';
    },
    async setItem() {},
  };
  const store = createInputSourceStore({
    storage,
    supported: true,
    createCell: cell,
    dispatchEvent: () => {},
  });

  const init = store.initialize();
  await store.setQuickLauncher('english');
  resolveGet('chinese');
  await init;

  assert.equal(store.mainWindow(), 'chinese');
  assert.equal(store.quickLauncher(), 'english');
});

test('non-macOS store is a complete no-op', async () => {
  const storage = memoryStorage({
    [INPUT_SOURCE_STORAGE_KEYS.mainWindow]: 'chinese',
    [INPUT_SOURCE_STORAGE_KEYS.quickLauncher]: 'english',
  });
  const events = [];
  const store = createInputSourceStore({
    storage,
    supported: false,
    createCell: cell,
    dispatchEvent: (event) => {
      events.push(event);
    },
  });

  await store.initialize();
  assert.equal(store.mainWindow(), 'keep');
  assert.equal(store.quickLauncher(), 'keep');
  store.onMainWindowFocus();
  store.onQuickLauncherOpen();
  store.onQuickLauncherClose();
  assert.deepEqual(events, []);
});
