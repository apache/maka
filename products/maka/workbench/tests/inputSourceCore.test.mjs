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
import { setImmediate as drain } from 'node:timers/promises';
import {
  applyQuickToolsSettingsLocally,
  readQuickToolsPreferences,
  startQuickToolsSyncEngine,
} from '../app/quickToolsSettingsCore.ts';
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
    async removeItem(key) {
      map.delete(key);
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
} = {}) {
  let current = initialCurrent;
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
  };
}

test('normalizeInputSourceId treats only empty, control chars, and overlong values as null', () => {
  assert.equal(normalizeInputSourceId(null), null);
  assert.equal(normalizeInputSourceId(undefined), null);
  assert.equal(normalizeInputSourceId(''), null);
  assert.equal(normalizeInputSourceId('   '), null);
  assert.equal(normalizeInputSourceId('com.apple\n.ABC'), null);
  assert.equal(normalizeInputSourceId('x'.repeat(257)), null);
  assert.equal(normalizeInputSourceId('keep'), 'keep');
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

test('main window switches after app deactivation (including via sheet), preserves pure sheet return', async () => {
  const host = fakeHost({
    initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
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

  // Pure in-app sheet open/close (no app deactivation) preserves manual switch.
  host.current = 'com.tencent.inputmethod.wetype.pinyin';
  store.onMainWindowBlur();
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(
    host.current,
    'com.tencent.inputmethod.wetype.pinyin',
    'returning from a sheet/file picker/popover without app deactivation must preserve manual switch',
  );

  // Open sheet -> switch to another app (lifecycle deactivates) -> return & dismiss sheet -> switches!
  store.onMainWindowBlur();
  store.onApplicationDeactivate();
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(
    host.current,
    'com.apple.keylayout.ABC',
    'sheet open -> external app round trip -> sheet dismiss must apply configured main window input source',
  );

  // Direct rapid external app round trip (no async frontmost query race).
  host.current = 'com.tencent.inputmethod.wetype.pinyin';
  store.onMainWindowBlur();
  store.onApplicationDeactivate();
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');
});

test('quick launcher switches once on key focus, ignores refocus, and restores on close unless manually changed', async () => {
  const host = fakeHost({
    initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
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

  // Reopening launcher switches Shuangpin -> ABC, and blur followed by close restores Shuangpin.
  store.onQuickLauncherFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  store.onQuickLauncherBlur();
  store.onQuickLauncherClose();
  await store.flush();
  assert.equal(host.current, 'com.apple.inputmethod.SCIM.Shuangpin');
});

test('launcher blur cancels an in-flight focus switch without overwriting the external app or restoring on close', async () => {
  let resolveCurrent;
  let current = 'com.tencent.inputmethod.wetype.pinyin';
  const selectCalls = [];
  const host = {
    async listInputSources() {
      return [
        { id: 'com.apple.keylayout.ABC', name: 'ABC' },
        { id: 'com.apple.inputmethod.SCIM.Shuangpin', name: 'Shuangpin' },
        { id: 'com.tencent.inputmethod.wetype.pinyin', name: 'WeType' },
      ];
    },
    currentInputSource() {
      return new Promise((resolve) => {
        resolveCurrent = resolve;
      });
    },
    async selectInputSource(id) {
      selectCalls.push(id);
      current = id;
      return true;
    },
  };

  const store = createInputSourceStore({
    storage: memoryStorage(),
    supported: true,
    createCell: cell,
    host,
  });

  await store.initialize();
  await store.setQuickLauncher('com.apple.keylayout.ABC');

  // Launcher becomes key and starts reading currentInputSource().
  store.onQuickLauncherFocus();
  await Promise.resolve();

  // Before currentInputSource() resolves, panel blurs (e.g. closeOnBlur=false or conversing owner.leave())
  // and the external app changes to Shuangpin.
  store.onQuickLauncherBlur();
  current = 'com.apple.inputmethod.SCIM.Shuangpin';

  // Late currentInputSource() resolves with the stale pre-blur value -> must be cancelled!
  resolveCurrent('com.tencent.inputmethod.wetype.pinyin');
  await store.flush();
  assert.deepEqual(selectCalls, []);
  assert.equal(current, 'com.apple.inputmethod.SCIM.Shuangpin');

  // Subsequent launcher close must not restore an older source over the external app either.
  store.onQuickLauncherClose();
  await store.flush();
  assert.deepEqual(selectCalls, []);
  assert.equal(current, 'com.apple.inputmethod.SCIM.Shuangpin');
});

test('Bug 1: delayed launcher close while main window is focused never clobbers manual switch', async () => {
  for (const mainWindowPref of [
    'com.apple.keylayout.ABC',
    'com.apple.inputmethod.SCIM.Shuangpin',
    null,
  ]) {
    const host = fakeHost({
      initialCurrent: 'com.tencent.inputmethod.wetype.pinyin',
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
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');

  // Launcher closes -> still restores WeType!
  store.onQuickLauncherClose();
  await store.flush();
  assert.equal(host.current, 'com.tencent.inputmethod.wetype.pinyin');
});

test('Maka -> Quick Launcher -> external app -> Maka re-arms main window switch via lifecycle', async () => {
  const host = fakeHost({
    initialCurrent: 'com.apple.keylayout.ABC',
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

  // Open launcher over Maka (app stays active), then click external app (lifecycle deactivates).
  store.onMainWindowBlur();
  store.onQuickLauncherFocus();
  await store.flush();

  host.current = 'com.tencent.inputmethod.wetype.pinyin';
  store.onQuickLauncherBlur();
  store.onQuickLauncherClose();
  store.onApplicationDeactivate();
  await store.flush();

  // Return to Maka main window -> must switch back to ABC.
  store.onMainWindowFocus();
  await store.flush();
  assert.equal(host.current, 'com.apple.keylayout.ABC');
});

test('store does not overwrite user edits made before initialize resolves and notifies only local edits', async () => {
  let resolveGet;
  const storage = {
    async getItem(key) {
      if (key === INPUT_SOURCE_STORAGE_KEYS.quickLauncher && !resolveGet) {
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
  store.onApplicationDeactivate();
  store.onMainWindowFocus();
  store.onQuickLauncherFocus();
  store.onQuickLauncherBlur();
  store.onQuickLauncherClose();
  await store.flush();
  assert.deepEqual(host.selectCalls, []);
});

test('input source writes preserve selection order and recover after a failed save', async () => {
  for (const field of ['mainWindow', 'quickLauncher']) {
    const storage = memoryStorage();
    const first = Promise.withResolvers();
    let notifications = 0;
    storage.setItem = async (key, value) => {
      if (value === 'A') await first.promise;
      if (value === 'C') throw new Error('save failed');
      storage.map.set(key, value);
    };
    const store = createInputSourceStore({
      storage,
      supported: true,
      createCell: cell,
      host: fakeHost(),
      onQuickLauncherLocalChange: () => {
        notifications += 1;
      },
    });
    await store.initialize();
    const select = field === 'mainWindow' ? store.setMainWindow : store.setQuickLauncher;
    await assert.rejects(select('C'), /save failed/);
    assert.equal(store[field](), null);
    const a = select('A');
    const b = select('B');
    await Promise.resolve();
    first.resolve();
    await Promise.all([a, b]);
    assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS[field]), 'B');
    await assert.rejects(select('C'), /save failed/);
    assert.equal(store[field](), 'B');
    assert.equal(notifications, field === 'quickLauncher' ? 2 : 0);
    await select(null);
    assert.equal(store[field](), null);
    assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS[field]), '');
  }
});

test('a failed launcher save does not replace an externally applied choice', async () => {
  const storage = memoryStorage();
  const gate = Promise.withResolvers();
  storage.setItem = () => gate.promise;
  const store = createInputSourceStore({
    storage,
    supported: true,
    createCell: cell,
    host: fakeHost(),
  });
  await store.initialize();
  const edit = store.setQuickLauncher('local');
  await Promise.resolve();
  store.syncQuickLauncherFromExternal('external');
  gate.reject(new Error('save failed'));
  await assert.rejects(edit, /save failed/);
  assert.equal(store.quickLauncher(), 'external');
});

test('a launcher selection made during Quick Tools apply wins in both storage and the cell', async () => {
  const storage = memoryStorage();
  // Model a store retained across a workbench bundle reload.
  const earlier = await import('../app/inputSourceCore.ts?earlier');
  const store = earlier.createInputSourceStore({
    storage,
    supported: true,
    createCell: cell,
    host: fakeHost(),
  });
  await store.initialize();
  const started = Promise.withResolvers();
  const release = Promise.withResolvers();
  storage.setItem = async (key, value) => {
    storage.map.set(key, value);
    if (value === 'external') {
      started.resolve();
      await release.promise;
    }
  };
  const apply = applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => 1,
    advanceRevision: () => 2,
    expectedRevision: 1,
    expectedBefore: await readQuickToolsPreferences(storage, 'macos'),
    changes: [{ field: 'defaultInputSource', before: null, after: 'external' }],
    onApplied: (settings) => store.syncQuickLauncherFromExternal(settings.defaultInputSource),
  });
  await started.promise;
  const local = store.setQuickLauncher('local');
  release.resolve();
  assert.equal((await apply).status, 'applied');
  await local;
  assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS.quickLauncher), 'local');
  assert.equal(store.quickLauncher(), 'local');
});

test('a rejected flush restores the exact previous input source or removes a new key', async () => {
  for (const field of ['mainWindow', 'quickLauncher']) {
    for (const before of [undefined, '', ' saved ']) {
      const key = INPUT_SOURCE_STORAGE_KEYS[field];
      const storage = memoryStorage(before === undefined ? {} : { [key]: before });
      storage.setItem = async (k, v) => {
        storage.map.set(k, v);
        if (v === 'failed') throw new Error('flush failed');
      };
      const store = createInputSourceStore({
        storage,
        supported: true,
        createCell: cell,
        host: fakeHost(),
      });
      await store.initialize();
      const select = field === 'mainWindow' ? store.setMainWindow : store.setQuickLauncher;
      await assert.rejects(select('failed'), /flush failed/);
      assert.equal(storage.map.get(key), before);
      assert.equal(store[field](), normalizeInputSourceId(before));
      const rejected = select('failed');
      const later = select('later');
      await assert.rejects(rejected, /flush failed/);
      await later;
      assert.equal(storage.map.get(key), 'later');
      assert.equal(store[field](), 'later');
    }
  }
});

for (const status of ['applied', 'conflict']) {
  test(`launcher selection persists while the ${status} snapshot is still syncing`, async () => {
    const storage = memoryStorage();
    const store = createInputSourceStore({
      storage,
      supported: true,
      createCell: cell,
      host: fakeHost(),
    });
    await store.initialize();
    const sync = Promise.withResolvers();
    const release = Promise.withResolvers();
    const reply = Promise.withResolvers();
    const stop = startQuickToolsSyncEngine({
      storage,
      platform: 'macos',
      clientId: 'test',
      getCommands: () => [],
      subscribeCommands: () => () => {},
      resolveCommandTitle: () => undefined,
      host: {
        async subscribe(_, method, input) {
          const events = [
            {
              kind: 'apply',
              requestId: 'test',
              expectedRevision: status === 'applied' ? 1 : 0,
              expectedBefore: input.settings,
              changes: [{ field: 'defaultInputSource', before: null, after: 'external' }],
            },
          ];
          return {
            next: async () => events.shift() ?? new Promise(() => {}),
            async close() {},
          };
        },
        async query(_, method, input) {
          if (method === 'quickToolsSync') {
            sync.resolve(input.settings.defaultInputSource);
            await release.promise;
          } else reply.resolve(input.result.status);
        },
      },
    });
    try {
      assert.equal(await sync.promise, status === 'applied' ? 'external' : undefined);
      const save = store.setQuickLauncher('local');
      await drain();
      assert.equal(storage.map.get(INPUT_SOURCE_STORAGE_KEYS.quickLauncher), 'local');
      release.resolve();
      await save;
      assert.equal(await reply.promise, status);
    } finally {
      release.resolve();
      stop();
    }
  });
}
