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
  buildInputSourceChoices,
  createInputSourceStore,
  INPUT_SOURCE_STORAGE_KEYS,
  normalizeInputSourceId,
  resolveInputSourceLabel,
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

function fakeHost({
  sources = [
    { id: 'com.apple.keylayout.ABC', name: 'ABC' },
    { id: 'com.apple.inputmethod.SCIM.Shuangpin', name: 'Shuangpin' },
    { id: 'com.tencent.inputmethod.wetype.pinyin', name: 'WeType' },
  ],
  initialCurrent = 'com.tencent.inputmethod.wetype.pinyin',
  initialAppActive = false,
} = {}) {
  let current = initialCurrent;
  let appActive = initialAppActive;
  const selectCalls = [];
  const enabled = new Set(sources.map((s) => s.id));
  return {
    sources,
    selectCalls,
    get current() {
      return current;
    },
    set current(next) {
      current = next;
    },
    get appActive() {
      return appActive;
    },
    set appActive(next) {
      appActive = next;
    },
    disable(id) {
      enabled.delete(id);
    },
    async listInputSources() {
      return sources.filter((s) => enabled.has(s.id));
    },
    async currentInputSource() {
      return current;
    },
    async selectInputSource(id) {
      selectCalls.push(id);
      if (!enabled.has(id)) return false;
      current = id;
      return true;
    },
    async isApplicationActive() {
      return appActive;
    },
  };
}

test('normalizeInputSourceId treats keep, empty, control chars, and overlong values as null', () => {
  assert.equal(normalizeInputSourceId(null), null);
  assert.equal(normalizeInputSourceId(undefined), null);
  assert.equal(normalizeInputSourceId(''), null);
  assert.equal(normalizeInputSourceId('   '), null);
  assert.equal(normalizeInputSourceId('keep'), null);
  assert.equal(normalizeInputSourceId('com.apple\n.ABC'), null);
  assert.equal(normalizeInputSourceId('x'.repeat(257)), null);
  assert.equal(normalizeInputSourceId('  com.apple.keylayout.ABC  '), 'com.apple.keylayout.ABC');
  assert.equal(
    normalizeInputSourceId('com.tencent.inputmethod.wetype.pinyin'),
    'com.tencent.inputmethod.wetype.pinyin',
  );
});

test('supportsInputSourceSwitching is macOS desktop only', () => {
  assert.equal(supportsInputSourceSwitching('macos', true, 'desktop'), true);
  assert.equal(supportsInputSourceSwitching('macos', false, 'desktop'), false);
  assert.equal(supportsInputSourceSwitching('macos', true, 'terminal'), false);
  assert.equal(supportsInputSourceSwitching('windows', true, 'desktop'), false);
  assert.equal(supportsInputSourceSwitching('linux', true, 'desktop'), false);
});

test('buildInputSourceChoices lists Keep current, enabled sources, and unavailable fallback', () => {
  const sources = [
    { id: 'com.apple.keylayout.ABC', name: 'ABC' },
    { id: 'com.tencent.inputmethod.wetype.pinyin', name: 'WeType' },
  ];
  const labels = { keep: 'Keep current', unavailable: 'Unavailable' };

  assert.deepEqual(buildInputSourceChoices(sources, null, labels), [
    { value: '', title: 'Keep current' },
    { value: 'com.apple.keylayout.ABC', title: 'ABC' },
    { value: 'com.tencent.inputmethod.wetype.pinyin', title: 'WeType' },
  ]);

  assert.deepEqual(buildInputSourceChoices(sources, 'im.rime.inputmethod.Squirrel.Hans', labels), [
    { value: '', title: 'Keep current' },
    { value: 'com.apple.keylayout.ABC', title: 'ABC' },
    { value: 'com.tencent.inputmethod.wetype.pinyin', title: 'WeType' },
    {
      value: 'im.rime.inputmethod.Squirrel.Hans',
      title: 'im.rime.inputmethod.Squirrel.Hans (Unavailable)',
    },
  ]);

  assert.equal(resolveInputSourceLabel(null, sources, 'Keep current'), 'Keep current');
  assert.equal(
    resolveInputSourceLabel('com.tencent.inputmethod.wetype.pinyin', sources, 'Keep current'),
    'WeType',
  );
  assert.equal(
    resolveInputSourceLabel('im.rime.inputmethod.Squirrel.Hans', sources, 'Keep current'),
    'im.rime.inputmethod.Squirrel.Hans',
  );
});

test('main window switches when returning from an external app, but not from sheets/popovers', async () => {
  const host = fakeHost({
    initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
    initialAppActive: true,
  });
  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    host,
  });

  await store.initialize();
  await store.setMainWindow('com.apple.keylayout.ABC');

  // Initial startup focus switches to ABC.
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  // User manually switches to WeType, opens a file picker/sheet (app stays active), and closes it.
  host.current = 'com.tencent.inputmethod.wetype.pinyin';
  host.appActive = true;
  store.onMainWindowBlur();
  await store.flush();
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(
    host.current,
    'com.tencent.inputmethod.wetype.pinyin',
    'returning from a sheet/file picker/popover must not override manual switch',
  );

  // User switches to Safari (app becomes inactive) and returns to Maka.
  host.appActive = false;
  store.onMainWindowBlur();
  await store.flush();
  host.appActive = true;
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(
    host.current,
    'com.apple.keylayout.ABC',
    'returning from an external app applies configured main window input source',
  );
});

test('quick launcher switches once on key focus, ignores refocus, and restores on close unless manually changed', async () => {
  const host = fakeHost({
    initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
    initialAppActive: false,
  });
  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    host,
  });

  await store.initialize();
  await store.setQuickLauncher('com.apple.keylayout.ABC');

  // Panel becomes key window -> switches WeType -> ABC.
  store.onQuickLauncherFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  // User manually switches inside open launcher, then refocuses panel -> must NOT clobber.
  host.current = 'com.apple.inputmethod.SCIM.Shuangpin';
  store.onQuickLauncherBlur();
  store.onQuickLauncherFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.inputmethod.SCIM.Shuangpin');

  // Closing launcher after a manual switch must NOT restore WeType.
  store.onQuickLauncherClose();
  await store.flush();
  assert.equal(host.current, 'com.apple.inputmethod.SCIM.Shuangpin');

  // Reopening launcher switches Shuangpin -> ABC, and closing without manual change restores Shuangpin.
  store.onQuickLauncherFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  store.onQuickLauncherClose();
  await store.flush();
  assert.equal(host.current, 'com.apple.inputmethod.SCIM.Shuangpin');
});

test('Bug 1: delayed launcher close while main window is focused never clobbers manual switch', async () => {
  for (const mainWindowPref of [
    'com.apple.keylayout.ABC',
    'com.apple.inputmethod.SCIM.Shuangpin',
    null,
  ]) {
    const host = fakeHost({
      initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
      initialAppActive: false,
    });
    const store = createInputSourceStore({
      storage: memoryStorage(),
      supported: true,
      createCell: cell,
      host,
    });

    await store.initialize();
    await store.setMainWindow(mainWindowPref);
    await store.setQuickLauncher('com.apple.keylayout.ABC');

    // Quick Launcher opens over Safari and switches WeType -> ABC.
    store.onQuickLauncherFocus();
    await store.flush();
    assert.equal(host.current, 'com.apple.keylayout.ABC');

    // User clicks Maka main window while Quick Launcher stays mounted (e.g. saving draft).
    host.appActive = true;
    store.onMainWindowFocus();
    await store.flush();

    // User manually switches to WeType in the main window.
    host.current = 'com.tencent.inputmethod.wetype.pinyin';

    // Delayed QuickLauncherClose arrives -> must NOT clobber user's manual WeType!
    store.onQuickLauncherClose();
    await store.flush();
    assert.equal(
      host.current,
      'com.tencent.inputmethod.wetype.pinyin',
      `delayed close clobbered manual switch for mainWindowPref=${String(mainWindowPref)}`,
    );
  }
});

test('Bug 2: unavailable main window target preserves launcher restore target on close', async () => {
  const host = fakeHost({
    initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
    initialAppActive: false,
  });
  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    host,
  });

  await store.initialize();
  await store.setMainWindow('com.removed.UnavailableIME');
  await store.setQuickLauncher('com.apple.keylayout.ABC');

  // Launcher opens over Safari and switches WeType -> ABC.
  store.onQuickLauncherFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  // Main window gains focus, tries unavailable IME (fails gracefully), does NOT drop restore state.
  host.appActive = true;
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  // Launcher closes -> still restores WeType!
  store.onQuickLauncherClose();
  await store.flush();
  assert.equal(host.current, 'com.tencent.inputmethod.wetype.pinyin');
});

test('Maka -> Quick Launcher -> external app -> Maka re-arms main window switch', async () => {
  const host = fakeHost({
    initialCurrent: 'com.apple.keylayout.ABC',
    initialAppActive: true,
  });
  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    host,
  });

  await store.initialize();
  await store.setMainWindow('com.apple.keylayout.ABC');
  await store.setQuickLauncher('com.apple.keylayout.ABC');

  store.onMainWindowFocus();
  await store.flush();

  // Open launcher over Maka (Maka stays active), then click external app (Maka becomes inactive).
  host.appActive = true;
  store.onMainWindowBlur();
  store.onQuickLauncherFocus();
  await store.flush();

  host.appActive = false;
  host.current = 'com.tencent.inputmethod.wetype.pinyin';
  store.onQuickLauncherBlur();
  store.onQuickLauncherClose();
  await store.flush();

  // Return to Maka main window -> must switch back to ABC.
  host.appActive = true;
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');
});

test('store does not overwrite user edits made before initialize resolves and notifies only local edits', async () => {
  let resolveGet;
  const storage = {
    async getItem(key) {
      if (key === INPUT_SOURCE_STORAGE_KEYS.quickLauncher) {
        return new Promise((resolve) => {
          resolveGet = resolve;
        });
      }
      return 'com.apple.inputmethod.SCIM.Shuangpin';
    },
    async setItem() {},
  };
  let quickLocalChanges = 0;
  const store = createInputSourceStore({
    storage,
    supported: true,
    createCell: cell,
    host: fakeHost(),
    onQuickLauncherLocalChange: () => {
      quickLocalChanges += 1;
    },
  });

  const init = store.initialize();
  await store.setQuickLauncher('com.apple.keylayout.ABC');
  resolveGet('com.tencent.inputmethod.wetype.pinyin');
  await init;

  assert.equal(store.mainWindow(), 'com.apple.inputmethod.SCIM.Shuangpin');
  assert.equal(store.quickLauncher(), 'com.apple.keylayout.ABC');
  assert.equal(quickLocalChanges, 1);

  store.syncQuickLauncherFromExternal(null);
  assert.equal(store.quickLauncher(), null);
  assert.equal(quickLocalChanges, 1);
});

test('non-macOS store is a complete no-op', async () => {
  const storage = memoryStorage({
    [INPUT_SOURCE_STORAGE_KEYS.mainWindow]: 'com.apple.keylayout.ABC',
    [INPUT_SOURCE_STORAGE_KEYS.quickLauncher]: 'com.apple.keylayout.ABC',
  });
  const host = fakeHost();
  const store = createInputSourceStore({
    storage,
    supported: false,
    createCell: cell,
    host,
  });

  await store.initialize();
  assert.equal(store.mainWindow(), null);
  assert.equal(store.quickLauncher(), null);
  assert.deepEqual(store.sources(), []);
  store.onMainWindowFocus();
  store.onQuickLauncherFocus();
  store.onQuickLauncherClose();
  await store.flush();
  assert.deepEqual(host.selectCalls, []);
});
