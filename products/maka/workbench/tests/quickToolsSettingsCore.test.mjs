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
import { claimShortcutRecording } from '../app/quick-commands.ts';
import {
  getQuickToolsAgentBridge,
  notifyQuickToolsLocalChange,
  publishQuickToolsExternalApply,
  registerQuickToolsAgentBridge,
  registerQuickToolsShortcutReconciler,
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
  MAX_COMMAND_KEYWORD_LENGTH,
  MAX_COMMAND_KEYWORDS,
  MAX_COMMAND_TITLE_LENGTH,
  MAX_COMMANDS,
  QUICK_TOOLS_STORAGE_KEYS,
  readQuickToolsPreferences,
  sanitizeCommandCatalog,
  startQuickToolsSyncEngine,
  writeQuickToolsPreferences,
} from '../app/quickToolsSettingsCore.ts';

function memoryStorage(initial = {}, options = {}) {
  const map = new Map(Object.entries(initial));
  return {
    map,
    async getItem(key) {
      return map.has(key) ? map.get(key) : null;
    },
    async setItem(key, value) {
      if (options.failSetItem) {
        throw options.failSetItem(key, value);
      }
      map.set(key, value);
    },
    async removeItem(key) {
      map.delete(key);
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
      if (reject.has(shortcut)) return false;
      registered.set(shortcut, onPress);
      return true;
    },
    unregister(shortcut) {
      registered.delete(shortcut);
    },
  };
}

function buildTargets(prefs, onPress = () => {}) {
  if (!prefs.toolsEnabled) return [];
  const list = [
    {
      shortcut: prefs.launcherShortcut,
      field: 'launcherShortcut',
      ownerId: 'launcher',
      onPress,
    },
  ];
  for (const [key, choice] of Object.entries(prefs.commands ?? {})) {
    if (choice?.shortcut) {
      list.push({
        shortcut: choice.shortcut,
        field: `commands.${key}.shortcut`,
        ownerId: `command:${key}`,
        onPress,
      });
    }
  }
  return list;
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function waitUntil(predicate, timeoutMs = 1000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error('Timed out waiting for condition');
}

test('shortcut whitelist respects macOS vs non-Apple reserved shortcuts', () => {
  assert.equal(isRecordableShortcut('alt+space', true), true);
  assert.equal(isRecordableShortcut('cmd+shift+k', true), true);
  assert.equal(isRecordableShortcut('cmd+q', true), false);
  assert.equal(isRecordableShortcut('cmd+ctrl+f', true), false);
  assert.equal(isRecordableShortcut('cmd+q', false), true);
  assert.equal(isRecordableShortcut('ctrl+q', false), false);
  assert.equal(isRecordableShortcut('alt+f4', false), false);
  assert.equal(isRecordableShortcut('f11', true), true);
  assert.equal(isRecordableShortcut('f11', false), false);
  assert.equal(isRecordableShortcut('shift+a', true), false);
  assert.equal(isRecordableShortcut('a', true), false);
});

test('a rejected Quick Tools batch restores raw settings and permits the original retry', async () => {
  const { clipboardHistoryLimit, screenshot } = QUICK_TOOLS_STORAGE_KEYS;
  for (const failedKey of [clipboardHistoryLimit, screenshot]) {
    const storage = memoryStorage({ [screenshot]: '{"future":true,"size":"medium"}' });
    const original = new Map(storage.map);
    const write = storage.setItem;
    storage.setItem = async (key, value) => {
      await write(key, value);
      if (key === failedKey) {
        storage.setItem = write;
        throw new Error('disk write failed');
      }
    };
    let revision = 1;
    const request = {
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: 1,
      expectedBefore: await readQuickToolsPreferences(storage, 'macos'),
      changes: [
        { field: 'clipboardHistoryLimit', before: 50, after: 100 },
        { field: 'screenshot.size', before: 'medium', after: 'large' },
      ],
    };
    await assert.rejects(applyQuickToolsSettingsLocally(request), /disk write failed/);
    assert.deepEqual(storage.map, original);
    assert.equal(revision, 1);
    assert.equal((await applyQuickToolsSettingsLocally(request)).status, 'applied');
    assert.equal(revision, 2);
  }
});

test('Quick Tools rollback preserves a newer value and reports incomplete recovery', async () => {
  const { clipboardHistoryLimit, toolsEnabled, screenshot } = QUICK_TOOLS_STORAGE_KEYS;
  const storage = memoryStorage({ [clipboardHistoryLimit]: '50' });
  const write = storage.setItem;
  storage.setItem = async (key, value) => {
    if (key === screenshot) {
      storage.map.set(toolsEnabled, 'false');
      throw new Error('batch rejected');
    }
    if (key === clipboardHistoryLimit && value === '50') throw new Error('restore rejected');
    await write(key, value);
  };
  await assert.rejects(
    writeQuickToolsPreferences(
      storage,
      { ...DEFAULT_QUICK_TOOLS_PREFERENCES, toolsEnabled: true, clipboardHistoryLimit: 100 },
      new Set(['toolsEnabled', 'clipboardHistoryLimit', 'screenshot.size']),
    ),
    (error) => error instanceof AggregateError && error.errors.length === 2,
  );
  assert.equal(storage.map.get(toolsEnabled), 'false');
});

test('a damaged command blocks replacement without blocking unrelated preferences', async () => {
  const { commands, clipboardHistoryLimit } = QUICK_TOOLS_STORAGE_KEYS;
  const stored = JSON.stringify({
    'clipboard-history-ui/tool/clipboard': { alias: 'cb' },
    damaged: { alias: 123 },
  });
  const storage = memoryStorage({ [commands]: stored });
  const next = {
    ...DEFAULT_QUICK_TOOLS_PREFERENCES,
    commands: { 'quick-notes-ui/tool/notes': { alias: 'cc' } },
    clipboardHistoryLimit: 100,
  };
  await assert.rejects(
    writeQuickToolsPreferences(
      storage,
      next,
      new Set(['commands.quick-notes-ui/tool/notes.alias', 'clipboardHistoryLimit']),
    ),
    /damaged/,
  );
  assert.equal(storage.map.get(commands), stored);
  assert.equal(storage.map.has(clipboardHistoryLimit), false);
  await writeQuickToolsPreferences(storage, next, new Set(['clipboardHistoryLimit']));
  assert.equal(storage.map.get(clipboardHistoryLimit), '100');
  assert.equal(storage.map.get(commands), stored);
});

test('a damaged command batch never reconciles away valid shortcuts', async () => {
  const { toolsEnabled, commands } = QUICK_TOOLS_STORAGE_KEYS;
  const key = 'clipboard-history-ui/tool/clipboard';
  const valid = { [key]: { shortcut: 'cmd+shift+v' } };
  const raw = JSON.stringify({ ...valid, damaged: { alias: 123 } });
  const storage = memoryStorage({ [toolsEnabled]: 'true', [commands]: raw });
  const adapter = fakeShortcuts();
  const coordinator = createShortcutCoordinator(adapter);
  const before = await readQuickToolsPreferences(storage, 'macos');
  await coordinator.sync(buildTargets({ ...before, commands: valid }));
  let calls = 0;
  let revision = 1;
  const request = {
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 1,
    expectedBefore: before,
    reconcileShortcuts(next, fields) {
      calls++;
      return coordinator.applyTransactional(buildTargets(next), undefined, fields);
    },
  };
  await assert.rejects(
    applyQuickToolsSettingsLocally({
      ...request,
      changes: [
        {
          field: 'commands.quick-notes-ui/tool/notes.shortcut',
          before: null,
          after: 'cmd+shift+k',
        },
      ],
    }),
    /damaged/,
  );
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
  assert.equal(calls, 0);
  assert.deepEqual(before.commands, valid);
  assert.equal(storage.map.get(commands), raw);
  assert.equal(revision, 1);

  storage.setItem = async () => {
    throw new Error('write refused');
  };
  await assert.rejects(
    applyQuickToolsSettingsLocally({
      ...request,
      changes: [{ field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+k' }],
    }),
    /write refused/,
  );
  assert.equal(calls, 2);
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
  assert.equal(revision, 1);

  storage.map.set(commands, '{');
  await assert.rejects(
    applyQuickToolsSettingsLocally({
      ...request,
      changes: [{ field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+k' }],
    }),
    /damaged/,
  );
  assert.equal(calls, 2);
  assert.equal(storage.map.get(commands), '{');
});

test('read/write preserves unknown screenshot fields, folder, and unmentioned commands', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
    [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v', alias: 'cb' },
      'screenshot-ui/tool/capture': { shortcut: 'cmd+shift+4', alias: 'shot' },
    }),
    [QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit]: '50',
    [QUICK_TOOLS_STORAGE_KEYS.quickQaSyncQuestions]: 'false',
    [QUICK_TOOLS_STORAGE_KEYS.screenshot]: JSON.stringify({
      folder: '/Users/alice/Screenshots',
      color: '#FF3B30',
      size: 'medium',
      pictureBoxes: true,
      futurePluginFlag: true,
      customPreset: { scale: 2 },
    }),
  });

  const before = await readQuickToolsPreferences(storage, 'macos');
  assert.equal(before.toolsEnabled, true);
  assert.equal(before.clipboardHistoryLimit, 50);
  assert.deepEqual(before.screenshot, { color: '#FF3B30', size: 'medium', pictureBoxes: true });

  let revision = 2;
  const result = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 2,
    expectedBefore: before,
    changes: [
      { field: 'defaultInputSource', before: null, after: 'com.apple.keylayout.ABC' },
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
  assert.equal(result.settings.defaultInputSource, 'com.apple.keylayout.ABC');
  assert.equal(
    storage.map.get(QUICK_TOOLS_STORAGE_KEYS.defaultInputSource),
    'com.apple.keylayout.ABC',
  );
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

  const storedScreenshot = JSON.parse(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.screenshot));
  assert.equal(storedScreenshot.folder, '/Users/alice/Screenshots');
  assert.equal(storedScreenshot.futurePluginFlag, true);
  assert.deepEqual(storedScreenshot.customPreset, { scale: 2 });
  assert.equal(storedScreenshot.color, '#2A8FFF');
});

test('local CAS detects mid-flight user edits and refuses to overwrite Storage', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit]: '50',
  });
  const staleBefore = await readQuickToolsPreferences(storage, 'macos');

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

test('OS shortcut registration conflict on changed field rolls back hotkeys and Storage', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
    [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v' },
    }),
  });
  const adapter = fakeShortcuts({ taken: ['cmd+shift+k'] });
  const coordinator = createShortcutCoordinator(adapter);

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
    changes: [
      { field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+k' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.shortcut',
        before: 'cmd+shift+v',
        after: 'cmd+shift+c',
      },
    ],
    reconcileShortcuts: (next, changedFields) =>
      coordinator.applyTransactional(
        buildTargets(next),
        undefined,
        !changedFields || changedFields.has('toolsEnabled') ? undefined : changedFields,
      ),
  });

  assert.equal(failed.status, 'shortcut_failed');
  assert.equal(failed.revision, 5);
  assert.equal(failed.failures.length, 1);
  assert.equal(failed.failures[0].field, 'launcherShortcut');
  assert.equal(failed.failures[0].shortcut, 'cmd+shift+k');
  assert.equal(failed.failures[0].reason, 'taken_by_another_app');
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
  assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.launcherShortcut), 'alt+space');
  assert.equal(revision, 5);
});

test('pre-existing OS shortcut conflict does not block unrelated launcher or command shortcut edits', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
    [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'alt+1' },
      'screenshot-ui/tool/capture': { shortcut: 'alt+2' },
    }),
  });
  const adapter = fakeShortcuts({ taken: ['alt+1'] });
  const coordinator = createShortcutCoordinator(adapter);
  const statuses = [];

  const initial = await readQuickToolsPreferences(storage, 'macos');
  await coordinator.sync(buildTargets(initial), (s, p) => statuses.push([s, p]));
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+2', 'alt+space']);
  statuses.length = 0;

  let revision = 1;
  const reconcile = (next, changedFields) =>
    coordinator.applyTransactional(
      buildTargets(next),
      (shortcut, problem) => statuses.push([shortcut, problem]),
      !changedFields || changedFields.has('toolsEnabled') ? undefined : changedFields,
    );

  // 1. Changing launcherShortcut succeeds despite untouched alt+1 conflict.
  const launcherRes = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 1,
    expectedBefore: initial,
    changes: [{ field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+space' }],
    reconcileShortcuts: reconcile,
  });
  assert.equal(launcherRes.status, 'applied');
  assert.equal(launcherRes.settings.launcherShortcut, 'cmd+shift+space');
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+2', 'cmd+shift+space']);
  assert.ok(statuses.some(([s, p]) => s === 'alt+1' && p === 'Taken by another app'));

  // 2. Changing another command shortcut succeeds despite untouched alt+1 conflict.
  const cmdRes = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 2,
    expectedBefore: launcherRes.settings,
    changes: [
      {
        field: 'commands.screenshot-ui/tool/capture.shortcut',
        before: 'alt+2',
        after: 'alt+3',
      },
    ],
    reconcileShortcuts: reconcile,
  });
  assert.equal(cmdRes.status, 'applied');
  assert.equal(cmdRes.settings.commands['screenshot-ui/tool/capture'].shortcut, 'alt+3');
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+3', 'cmd+shift+space']);

  // 3. Turning toolsEnabled false -> true enforces newly activated bindings and rolls back on alt+1.
  const disabledRes = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 3,
    expectedBefore: cmdRes.settings,
    changes: [{ field: 'toolsEnabled', before: true, after: false }],
    reconcileShortcuts: reconcile,
  });
  assert.equal(disabledRes.status, 'applied');
  assert.deepEqual([...adapter.registered.keys()], []);

  const reEnableRes = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 4,
    expectedBefore: disabledRes.settings,
    changes: [{ field: 'toolsEnabled', before: false, after: true }],
    reconcileShortcuts: reconcile,
  });
  assert.equal(reEnableRes.status, 'shortcut_failed');
  assert.equal(reEnableRes.failures[0].shortcut, 'alt+1');
  assert.deepEqual([...adapter.registered.keys()], []);
});

test('atomic shortcut swap between launcher and command succeeds without spurious collision', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
    [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { shortcut: 'cmd+shift+v' },
    }),
  });
  const adapter = fakeShortcuts();
  const coordinator = createShortcutCoordinator(adapter);
  const before = await readQuickToolsPreferences(storage, 'macos');
  await coordinator.sync(buildTargets(before));

  let revision = 1;
  const swapped = await applyQuickToolsSettingsLocally({
    storage,
    platform: 'macos',
    getRevision: () => revision,
    advanceRevision: () => ++revision,
    expectedRevision: 1,
    expectedBefore: before,
    changes: [
      { field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+v' },
      {
        field: 'commands.clipboard-history-ui/tool/clipboard.shortcut',
        before: 'cmd+shift+v',
        after: 'alt+space',
      },
    ],
    reconcileShortcuts: (next, changedFields) =>
      coordinator.applyTransactional(buildTargets(next), undefined, changedFields),
  });

  assert.equal(swapped.status, 'applied');
  assert.equal(swapped.settings.launcherShortcut, 'cmd+shift+v');
  assert.equal(
    swapped.settings.commands['clipboard-history-ui/tool/clipboard'].shortcut,
    'alt+space',
  );
  assert.deepEqual([...adapter.registered.keys()].sort(), ['alt+space', 'cmd+shift+v']);
});

test('sanitizeCommandCatalog filters invalid entries and clamps fields to Host contract', () => {
  const entries = [
    { key: 'bad key with spaces', title: 'Invalid Key', keywords: ['ok'] },
    { key: 'unicode/🔑/key', title: 'Non-ASCII Key', keywords: ['ok'] },
    { key: 'valid/blank-title', title: '   \u0007\n  ', keywords: ['ok'] },
    {
      key: 'clipboard-history-ui/tool/clipboard',
      title: `  Clip\u0000board \u001b${'x'.repeat(200)}  `,
      keywords: [
        '  cb\u0007  ',
        '\u0000',
        'k'.repeat(100),
        ...Array.from({ length: 40 }, (_, i) => `kw${i}`),
      ],
    },
    {
      key: 'clipboard-history-ui/tool/clipboard',
      title: 'Duplicate Key Ignored',
      keywords: [],
    },
    ...Array.from({ length: MAX_COMMANDS + 20 }, (_, i) => ({
      key: `plugin/cmd/${i}`,
      title: `Command ${i}`,
      keywords: [],
    })),
  ];

  const sanitized = sanitizeCommandCatalog(entries);
  assert.equal(sanitized.length, MAX_COMMANDS);
  assert.equal(sanitized[0].key, 'clipboard-history-ui/tool/clipboard');
  assert.equal(Array.from(sanitized[0].title).length, MAX_COMMAND_TITLE_LENGTH);
  assert.equal(/[\u0000-\u001f\u007f-\u009f]/.test(sanitized[0].title), false);
  assert.equal(sanitized[0].keywords.length, MAX_COMMAND_KEYWORDS);
  assert.equal(sanitized[0].keywords[0], 'cb');
  assert.equal(Array.from(sanitized[0].keywords[1]).length, MAX_COMMAND_KEYWORD_LENGTH);
  for (const kw of sanitized[0].keywords) {
    assert.equal(/[\u0000-\u001f\u007f-\u009f]/.test(kw), false);
  }
});

test('readQuickToolsPreferences strips control characters from legacy stored aliases', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.commands]: JSON.stringify({
      'clipboard-history-ui/tool/clipboard': { alias: '  C\u0007B\u001b  ' },
      'screenshot-ui/tool/capture': { alias: '\u0000\u0007' },
    }),
  });
  const prefs = await readQuickToolsPreferences(storage, 'macos');
  assert.deepEqual(prefs.commands, {
    'clipboard-history-ui/tool/clipboard': { alias: 'cb' },
  });
});

test('sync engine reconciles commands arriving while connect is in flight and local edits during reconnect', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit]: '50',
  });
  let commands = [];
  const commandListeners = new Set();
  const emitCommands = (next) => {
    commands = next;
    for (const fn of commandListeners) fn();
  };

  const connectCalls = [];
  const syncCalls = [];
  const streams = [];
  let connectDeferred = deferred();

  const host = {
    async subscribe(_service, method, input) {
      assert.equal(method, 'quickToolsConnect');
      connectCalls.push(input);
      const pending = connectDeferred;
      return pending.promise;
    },
    async query(_service, method, input) {
      if (method === 'quickToolsSync') {
        syncCalls.push(input);
        return { accepted: true, revision: input.revision };
      }
      return { accepted: true };
    },
  };

  const stop = startQuickToolsSyncEngine({
    host,
    storage,
    platform: 'macos',
    clientId: 'desktop-macos-race',
    getCommands: () => commands,
    subscribeCommands: (fn) => {
      commandListeners.add(fn);
      return () => commandListeners.delete(fn);
    },
    resolveCommandTitle: (key) => commands.find((c) => c.key === key)?.title,
    reconnectDelaysMs: [10],
  });

  try {
    // 1. Wait for first quickToolsConnect to be sent with empty commands [].
    await waitUntil(() => connectCalls.length === 1);
    assert.deepEqual(connectCalls[0].commands, []);
    assert.equal(connectCalls[0].revision, 1);

    // 2. While connect is STILL in flight, QuickLauncher populates commands AND user makes a local edit.
    emitCommands([
      { key: 'clipboard-history-ui/tool/clipboard', title: 'Clipboard history', keywords: ['cb'] },
    ]);
    await storage.setItem(QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit, '100');
    notifyQuickToolsLocalChange('clipboardHistoryLimit');

    // 3. Resolve connect; post-connect reconciliation must immediately push the newer revision & commands.
    const stream1Close = deferred();
    const stream1 = {
      next: () => stream1Close.promise,
      close: async () => {},
    };
    streams.push(stream1);
    connectDeferred.resolve(stream1);

    await waitUntil(() => syncCalls.length >= 1);
    const synced1 = syncCalls[syncCalls.length - 1];
    assert.equal(synced1.revision, 2);
    assert.equal(synced1.settings.clipboardHistoryLimit, 100);
    assert.equal(synced1.commands.length, 1);
    assert.equal(synced1.commands[0].key, 'clipboard-history-ui/tool/clipboard');

    // 4. Simulate disconnect, local edit while disconnected, and reconnect.
    connectDeferred = deferred();
    stream1Close.resolve(null);
    await waitUntil(() => connectCalls.length === 2);

    // Make a local edit while reconnect #2 is in flight!
    await storage.setItem(QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit, '200');
    notifyQuickToolsLocalChange('clipboardHistoryLimit');

    const stream2Close = deferred();
    const stream2 = {
      next: () => stream2Close.promise,
      close: async () => {},
    };
    connectDeferred.resolve(stream2);

    await waitUntil(() => syncCalls.some((call) => call.revision === 3));
    const synced2 = syncCalls.find((call) => call.revision === 3);
    assert.equal(synced2.settings.clipboardHistoryLimit, 200);
    stream2Close.resolve(null);
  } finally {
    stop();
  }
});

test('sync engine replies immediately with failed status when local apply throws and logs server rejections', async () => {
  const storage = memoryStorage(
    {
      [QUICK_TOOLS_STORAGE_KEYS.toolsEnabled]: 'true',
      [QUICK_TOOLS_STORAGE_KEYS.launcherShortcut]: 'alt+space',
    },
    {
      failSetItem: () => new Error('Storage quota exceeded'),
    },
  );
  const adapter = fakeShortcuts();
  const coordinator = createShortcutCoordinator(adapter);
  const initial = await readQuickToolsPreferences(storage, 'macos');
  await coordinator.sync(buildTargets(initial));
  const stopReconciler = registerQuickToolsShortcutReconciler((next, changedFields) =>
    coordinator.applyTransactional(buildTargets(next), undefined, changedFields),
  );

  const applyReplies = [];
  const warnings = [];
  const eventQueue = [
    {
      kind: 'apply',
      requestId: 'req-disk-fail',
      expectedRevision: 1,
      expectedBefore: initial,
      changes: [{ field: 'launcherShortcut', before: 'alt+space', after: 'cmd+shift+space' }],
    },
  ];
  const streamEnd = deferred();
  let syncShouldReject = true;

  const host = {
    async subscribe() {
      return {
        async next() {
          if (eventQueue.length > 0) return eventQueue.shift();
          return streamEnd.promise;
        },
        async close() {},
      };
    },
    async query(_service, method, input) {
      if (method === 'quickToolsApplyResult') {
        applyReplies.push(input);
        return { accepted: true };
      }
      if (method === 'quickToolsSync' && syncShouldReject) {
        syncShouldReject = false;
        throw new Error('invalid command title for "bad/tool"');
      }
      return { accepted: true, revision: input.revision };
    },
  };

  const stop = startQuickToolsSyncEngine({
    host,
    storage,
    platform: 'macos',
    clientId: 'desktop-macos-fail',
    getCommands: () => [],
    subscribeCommands: () => () => {},
    resolveCommandTitle: () => undefined,
    onWarn: (message, reason) => warnings.push([message, reason]),
  });

  try {
    await waitUntil(() => applyReplies.length === 1);
    assert.equal(applyReplies[0].requestId, 'req-disk-fail');
    assert.equal(applyReplies[0].result.status, 'failed');
    assert.match(applyReplies[0].result.message, /Storage quota exceeded/);
    // Shortcut must have been rolled back to alt+space after Storage.setItem threw.
    assert.deepEqual([...adapter.registered.keys()], ['alt+space']);

    // Trigger a non-network quickToolsSync rejection and verify warning is logged.
    notifyQuickToolsLocalChange('toolsEnabled');
    await waitUntil(() => warnings.some(([msg]) => msg.includes('sync rejected')));
    streamEnd.resolve(null);
  } finally {
    stop();
    stopReconciler();
  }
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

test('external apply forwards changedFields so unrelated updates do not overwrite local defaultInputSource', async () => {
  const storage = memoryStorage({
    [QUICK_TOOLS_STORAGE_KEYS.clipboardHistoryLimit]: '50',
  });
  const before = await readQuickToolsPreferences(storage, 'macos');
  let localQuickInputSource = 'com.apple.keylayout.ABC';
  let observedFields = null;

  const stopExternal = subscribeQuickToolsExternalApply((settings, changedFields) => {
    observedFields = changedFields ? [...changedFields] : null;
    if (changedFields && !changedFields.has('defaultInputSource')) return;
    localQuickInputSource = settings.defaultInputSource ?? null;
  });

  try {
    let revision = 1;
    const res = await applyQuickToolsSettingsLocally({
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: 1,
      expectedBefore: before,
      changes: [{ field: 'clipboardHistoryLimit', before: 50, after: 100 }],
      onApplied: (next, _rev, changedFields) => {
        publishQuickToolsExternalApply(next, changedFields);
      },
    });
    assert.equal(res.status, 'applied');
    assert.deepEqual(observedFields, ['clipboardHistoryLimit']);
    assert.equal(
      localQuickInputSource,
      'com.apple.keylayout.ABC',
      'unrelated external apply must not overwrite local defaultInputSource',
    );

    const afterFirst = await readQuickToolsPreferences(storage, 'macos');
    const res2 = await applyQuickToolsSettingsLocally({
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: 2,
      expectedBefore: afterFirst,
      changes: [
        {
          field: 'defaultInputSource',
          before: null,
          after: 'com.tencent.inputmethod.wetype.pinyin',
        },
      ],
      onApplied: (next, _rev, changedFields) => {
        publishQuickToolsExternalApply(next, changedFields);
      },
    });
    assert.equal(res2.status, 'applied');
    assert.deepEqual(observedFields, ['defaultInputSource']);
    assert.equal(localQuickInputSource, 'com.tencent.inputmethod.wetype.pinyin');

    // Only null clears defaultInputSource; literal strings such as "keep" persist verbatim so receipt and storage agree.
    const afterSecond = await readQuickToolsPreferences(storage, 'macos');
    const res3 = await applyQuickToolsSettingsLocally({
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: 3,
      expectedBefore: afterSecond,
      changes: [
        {
          field: 'defaultInputSource',
          before: 'com.tencent.inputmethod.wetype.pinyin',
          after: 'keep',
        },
      ],
      onApplied: (next, _rev, changedFields) => {
        publishQuickToolsExternalApply(next, changedFields);
      },
    });
    assert.equal(res3.status, 'applied');
    assert.equal(res3.settings.defaultInputSource, 'keep');
    assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.defaultInputSource), 'keep');

    const afterThird = await readQuickToolsPreferences(storage, 'macos');
    const res4 = await applyQuickToolsSettingsLocally({
      storage,
      platform: 'macos',
      getRevision: () => revision,
      advanceRevision: () => ++revision,
      expectedRevision: 4,
      expectedBefore: afterThird,
      changes: [{ field: 'defaultInputSource', before: 'keep', after: null }],
      onApplied: (next, _rev, changedFields) => {
        publishQuickToolsExternalApply(next, changedFields);
      },
    });
    assert.equal(res4.status, 'applied');
    assert.equal(res4.settings.defaultInputSource, undefined);
    assert.equal(storage.map.get(QUICK_TOOLS_STORAGE_KEYS.defaultInputSource), '');
    assert.equal(localQuickInputSource, null);
  } finally {
    stopExternal();
  }
});

test('active shortcut recording intercepts registered call, launcher, and command global hotkeys without firing actions', async () => {
  const registered = new Map();
  const adapter = {
    register(shortcut, onPress) {
      registered.set(shortcut, onPress);
      return Promise.resolve(true);
    },
    unregister(shortcut) {
      registered.delete(shortcut);
    },
    registered,
  };
  const coordinator = createShortcutCoordinator(adapter);
  let callToggles = 0;
  let launcherOpens = 0;
  let commandRuns = 0;

  await coordinator.sync([
    {
      shortcut: 'cmd+shift+c',
      field: 'bakaRealtime.call',
      ownerId: 'bakaRealtime',
      onPress: () => {
        callToggles += 1;
      },
    },
    {
      shortcut: 'alt+space',
      field: 'launcherShortcut',
      ownerId: 'launcher',
      onPress: () => {
        launcherOpens += 1;
      },
    },
    {
      shortcut: 'cmd+shift+n',
      field: 'commands.notes/new.shortcut',
      ownerId: 'command:notes/new',
      onPress: () => {
        commandRuns += 1;
      },
    },
  ]);

  const recordedA = [];
  const recordedB = [];
  const releaseA = claimShortcutRecording((key) => recordedA.push(key));
  try {
    adapter.registered.get('cmd+shift+c')?.();
    adapter.registered.get('alt+space')?.();
    adapter.registered.get('cmd+shift+n')?.();
    assert.deepEqual(recordedA, ['cmd+shift+c', 'alt+space', 'cmd+shift+n']);
    assert.equal(callToggles, 0);
    assert.equal(launcherOpens, 0);
    assert.equal(commandRuns, 0);

    // Switching directly to a second recorder must not be clobbered by the first recorder's cleanup.
    const releaseB = claimShortcutRecording((key) => recordedB.push(key));
    try {
      releaseA();
      adapter.registered.get('cmd+shift+c')?.();
      assert.deepEqual(recordedB, ['cmd+shift+c']);
      assert.equal(callToggles, 0);
    } finally {
      releaseB();
    }
  } finally {
    releaseA();
  }

  // After recording ends, global hotkeys resume normal dispatch.
  adapter.registered.get('cmd+shift+c')?.();
  adapter.registered.get('alt+space')?.();
  adapter.registered.get('cmd+shift+n')?.();
  assert.equal(callToggles, 1);
  assert.equal(launcherOpens, 1);
  assert.equal(commandRuns, 1);
});
