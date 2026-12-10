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
  getQuickToolsAgentBridge,
  notifyQuickToolsLocalChange,
  publishQuickToolsExternalApply,
  registerQuickToolsAgentBridge,
  subscribeQuickToolsAgentBridge,
  subscribeQuickToolsExternalApply,
  subscribeQuickToolsLocalChange,
  updateQuickToolsAgentBridge,
} from '../app/quickToolsSettingsBus.ts';
import {
  applyQuickToolsSettingsLocally,
  createShortcutCoordinator,
  DEFAULT_QUICK_TOOLS_PREFERENCES,
  isRecordableShortcut,
  QUICK_TOOLS_STORAGE_KEYS,
  readQuickToolsPreferences,
} from '../app/quickToolsSettingsCore.ts';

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

function fakeShortcuts(options = {}) {
  const registered = new Map();
  const reject = new Set(options.taken ?? []);
  const throwOn = new Map(Object.entries(options.throwOn ?? {}));
  return {
    registered,
    async register(shortcut, onPress) {
      if (throwOn.has(shortcut)) {
        throw new Error(throwOn.get(shortcut));
      }
      if (reject.has(shortcut) || registered.has(shortcut)) {
        return false;
      }
      registered.set(shortcut, onPress);
      return true;
    },
    unregister(shortcut) {
      registered.delete(shortcut);
    },
  };
}

test('whitelist validation enforces platform shortcuts and rejects excluded fields', async () => {
  assert.equal(isRecordableShortcut('alt+space', true), true);
  assert.equal(isRecordableShortcut('cmd+shift+k', true), true);
  assert.equal(isRecordableShortcut('cmd+q', true), false);
  assert.equal(isRecordableShortcut('cmd+q', false), true);
  assert.equal(isRecordableShortcut('alt+f4', false), false);
  assert.equal(isRecordableShortcut('f11', false), false);
  assert.equal(isRecordableShortcut('a', true), false);
  assert.equal(isRecordableShortcut('shift+a', true), false);

  const storage = memoryStorage();
  const base = await readQuickToolsPreferences(storage, 'macos');

  for (const invalidPatch of [
    { screenshot: { folder: '/Users/test/Desktop' } },
    { fileSearch: { roots: ['/'] } },
    { dictation: { deviceId: 'mic-1' } },
    { clipboardHistoryLimit: 75 },
    { screenshot: { color: '#123456' } },
    { screenshot: { size: 'xl' } },
    { launcherShortcut: 'cmd+q' },
    { commands: { 'clip/tool/cb': { shortcut: 'shift+a' } } },
    { commands: { 'clip/tool/cb': { alias: 'two word' } } },
    { commands: { 'clip/tool/cb': { alias: 'a'.repeat(33) } } },
  ]) {
    let rev = 1;
    await assert.rejects(() =>
      applyQuickToolsSettingsLocally({
        storage,
        platform: 'macos',
        getRevision: () => rev,
        advanceRevision: () => ++rev,
        expectedRevision: 1,
        expectedBefore: base,
        patch: invalidPatch,
        changes: [],
      }),
    );
  }
});

test('preserves excluded screenshot.folder on disk and preserves unmentioned commands', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.screenshot]: JSON.stringify({
      folder: '/Users/alice/Screenshots',
      color: '#FF3B30',
      size: 'medium',
      pictureBoxes: true,
    }),
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v', alias: 'cb' },
      'screenshot-ui/tool/capture': { shortcut: 'cmd+shift+4', alias: 'shot' },
    }),
  });
  const before = await readQuickToolsPreferences(storage, 'macos');
  let revision = 2;

  const result = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 2,
    expectedBefore: before,
    patch: {
      clipboardHistoryLimit: 100,
      quickQaSyncQuestions: true,
      screenshot: { color: '#2A8FFF', size: 'large', pictureBoxes: false },
      commands: {
        'clipboard-history-ui/tool/clipboard': { alias: null },
      },
    },
    changes: [
      { field: 'clipboardHistoryLimit', before: 50, after: 100 },
      { field: 'quickQaSyncQuestions', before: false, after: true },
      { field: 'screenshot.color', before: '#FF3B30', after: '#2A8FFF' },
      { field: 'screenshot.size', before: 'medium', after: 'large' },
      { field: 'screenshot.pictureBoxes', before: true, after: false },
      { field: 'commands.clipboard-history-ui/tool/clipboard.alias', before: 'cb', after: null },
    ],
  });

  assert.equal(result.status, 'applied');
  assert.equal(result.revision, 3);
  assert.equal(result.settings.clipboardHistoryLimit, 100);
  assert.equal(result.settings.quickQaSyncQuestions, true);
  assert.deepEqual(result.settings.screenshot, {
    color: '#2A8FFF',
    size: 'large',
    pictureBoxes: false,
  });
  assert.deepEqual(result.settings.commands, {
    'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v' },
    'screenshot-ui/tool/capture': { shortcut: 'cmd+shift+4', alias: 'shot' },
  });

  // Verify excluded folder was preserved untouched on disk.
  const storedScreenshot = JSON.parse(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.screenshot));
  assert.equal(storedScreenshot.folder, '/Users/alice/Screenshots');
  assert.equal(storedScreenshot.color, '#2A8FFF');
});

test('local CAS detects mid-flight user edits and refuses to overwrite Storage', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit]: '50',
  });
  const staleBefore = await readQuickToolsPreferences(storage, 'macos');

  // Simulate manual user edit in Settings UI before confirmation click.
  await storage.setItem(QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit, '200');
  let revision = 4;
  let conflictCallbackCount = 0;

  const result = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 3,
    expectedBefore: staleBefore,
    patch: { clipboardHistoryLimit: 100 },
    changes: [{ field: 'clipboardHistoryLimit', before: 50, after: 100 }],
    onConflict: () => {
      conflictCallbackCount += 1;
    },
  });

  assert.equal(result.status, 'conflict');
  assert.equal(result.expectedRevision, 3);
  assert.equal(result.actualRevision, 4);
  assert.deepEqual(result.conflictingFields, ['clipboardHistoryLimit']);
  assert.equal(result.settings.clipboardHistoryLimit, 200);
  assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit), '200');
  assert.equal(revision, 4);
  assert.equal(conflictCallbackCount, 1);
});

test('OS shortcut registration conflict rolls back hotkeys and Storage with zero dirty state', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
    [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v' },
    }),
  });
  const adapter = fakeShortcuts({ taken: ['cmd+shift+k'] });
  const coordinator = createShortcutCoordinator(adapter);
  const noop = () => {};

  const buildTargets = (prefs) => {
    if (!prefs.toolsEnabled) return [];
    const list = [
      {
        shortcut: prefs.launcherShortcut,
        field: 'launcherShortcut',
        ownerId: 'launcher',
        onPress: noop,
      },
    ];
    for (const [key, choice] of Object.entries(prefs.commands ?? {})) {
      if (choice?.shortcut) {
        list.push({
          shortcut: choice.shortcut,
          field: `commands.${key}.shortcut`,
          ownerId: `command:${key}`,
          onPress: noop,
        });
      }
    }
    return list;
  };

  const before = await readQuickToolsPreferences(storage, 'macos');
  await coordinator.sync(buildTargets(before));
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);

  let revision = 5;
  const failed = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 5,
    expectedBefore: before,
    patch: {
      launcherShortcut: 'cmd+shift+k',
      commands: {
        'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+c' },
      },
    },
    changes: [
      { field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+k' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.shortcut',
        before: 'cmd+shift+v',
        after: 'cmd+shift+c',
      },
    ],
    reconcileShortcuts: (next) => coordinator.applyTransactional(buildTargets(next)),
  });

  assert.equal(failed.status, 'shortcut_failed');
  assert.equal(failed.revision, 5);
  assert.equal(failed.failures.length, 1);
  assert.equal(failed.failures[0].field, 'launcherShortcut');
  assert.equal(failed.failures[0].shortcut, 'cmd+shift+k');
  assert.equal(failed.failures[0].reason, 'taken_by_another_app');

  // Previous shortcuts must be fully restored and Storage/revision unchanged.
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
  assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut), 'alt+space');
  assert.equal(revision, 5);

  // Now test an atomic swap between launcherShortcut and command shortcut: must succeed cleanly.
  const swapped = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 5,
    expectedBefore: before,
    patch: {
      launcherShortcut: 'cmd+shift+v',
      commands: {
        'clipboard-history-ui/tool/clipboard': { shortcut: 'alt+space' },
      },
    },
    changes: [
      { field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+v' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.shortcut',
        before: 'cmd+shift+v',
        after: 'alt+space',
      },
    ],
    reconcileShortcuts: (next) => coordinator.applyTransactional(buildTargets(next)),
  });
  assert.equal(swapped.status, 'applied');
  assert.equal(swapped.revision, 6);
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
  assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut), 'cmd+shift+v');
});

test('bus suppresses local-change echoes during external Agent apply', () => {
  const localEvents = [];
  const externalEvents = [];
  const stopLocal = subscribeQuickToolsLocalChange((field) => localEvents.push(field));
  const stopExternal = subscribeQuickToolsExternalApply((settings) => {
    externalEvents.push(settings.toolsEnabled);
    notifyQuickToolsLocalChange('toolsEnabled');
  });

  try {
    publishQuickToolsExternalApply({ ...DEFAULT_QUICK_TOOLS_PREFERENCES, toolsEnabled: true });
    assert.deepEqual(externalEvents, [true]);
    assert.deepEqual(localEvents, []);

    notifyQuickToolsLocalChange('toolsEnabled');
    assert.deepEqual(localEvents, ['toolsEnabled']);
  } finally {
    stopExternal();
    stopLocal();
  }
});

test('alias validation accepts aliases containing s and rejects whitespace/control chars without s', async () => {
  const storage = memoryStorage();
  let before = await readQuickToolsPreferences(storage, 'macos');
  let revision = 1;

  for (const validAlias of ['shot', 'snip', 'search']) {
    const applied = await applyQuickToolsSettingsLocally({
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: revision,
      expectedBefore: before,
      patch: { commands: { 'screenshot-ui/tool/capture': { alias: validAlias } } },
      changes: [
        {
          field: 'commands.screenshot-ui/tool/capture.alias',
          before: before.commands['screenshot-ui/tool/capture']?.alias ?? null,
          after: validAlias,
        },
      ],
    });
    assert.equal(applied.status, 'applied');
    assert.equal(applied.settings.commands['screenshot-ui/tool/capture']?.alias, validAlias);
    before = applied.settings;
  }

  for (const invalidAlias of ['two word', 'tab\tkey', 'ab\u0007c', 'ab\nc']) {
    await assert.rejects(() =>
      applyQuickToolsSettingsLocally({
        storage,
        platform: 'macos',
        getRevision: () => revision,
        advanceRevision: () => ++revision,
        expectedRevision: revision,
        expectedBefore: before,
        patch: { commands: { 'screenshot-ui/tool/capture': { alias: invalidAlias } } },
        changes: [],
      }),
    );
  }
});

test('rollback reports status when restoring a previous shortcut fails and awaits async onApplied', async () => {
  const registered = new Map();
  let registerCallsForAltSpace = 0;
  const flakyAdapter = {
    async register(shortcut, onPress) {
      if (shortcut === 'cmd+shift+k') return false;
      if (shortcut === 'alt+space') {
        registerCallsForAltSpace += 1;
        if (registerCallsForAltSpace > 1) return false;
      }
      registered.set(shortcut, onPress);
      return true;
    },
    unregister(shortcut) {
      registered.delete(shortcut);
    },
  };
  const coordinator = createShortcutCoordinator(flakyAdapter);
  const statuses = [];
  const noop = () => {};
  await coordinator.sync([
    { shortcut: 'alt+space', field: 'launcherShortcut', ownerId: 'launcher', onPress: noop },
  ]);
  const failures = await coordinator.applyTransactional(
    [{ shortcut: 'cmd+shift+k', field: 'launcherShortcut', ownerId: 'launcher', onPress: noop }],
    (shortcut, problem) => statuses.push([shortcut, problem]),
  );
  assert.equal(failures.length, 1);
  assert.deepEqual(statuses, [['alt+space', 'Taken by another app']]);

  const storage = memoryStorage();
  const before = await readQuickToolsPreferences(storage, 'macos');
  let revision = 1;
  let pushed = false;
  const res = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 1,
    expectedBefore: before,
    patch: { toolsEnabled: true },
    changes: [{ field: 'toolsEnabled', before: false, after: true }],
    onApplied: async () => {
      await new Promise((r) => setTimeout(r, 10));
      pushed = true;
    },
  });
  assert.equal(res.status, 'applied');
  assert.equal(pushed, true);
});

test('agent bridge subscription reacts to register, update, and cleanup', () => {
  const states = [];
  const stopSub = subscribeQuickToolsAgentBridge((bridge) => {
    states.push(bridge ? `${bridge.clientId}:${bridge.connected}` : null);
  });
  const stopBridge = registerQuickToolsAgentBridge({
    clientId: 'desktop-macos-1',
    platform: 'macos',
    connected: false,
    resolveCommandTitle: () => undefined,
  });
  try {
    updateQuickToolsAgentBridge({
      clientId: 'desktop-macos-1',
      platform: 'macos',
      connected: true,
      resolveCommandTitle: (key) => (key === 'clip' ? 'Clipboard History' : undefined),
    });
    assert.equal(getQuickToolsAgentBridge()?.resolveCommandTitle('clip'), 'Clipboard History');
  } finally {
    stopBridge();
    stopSub();
  }
  assert.deepEqual(states, ['desktop-macos-1:false', 'desktop-macos-1:true', null]);
});
