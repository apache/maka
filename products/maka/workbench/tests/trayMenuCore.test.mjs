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
  activateTrayMainWindow,
  addTrayMenuItem,
  buildNativeTrayMenu,
  canInsertTraySeparator,
  canMoveTrayMenuItem,
  countVisibleTrayTools,
  createTrayMenuStore,
  DEFAULT_TRAY_TOOL_SYMBOL,
  defaultTrayClickMode,
  FLOATING_CAPSULE_HIDE_SYMBOL,
  FLOATING_CAPSULE_SHOW_SYMBOL,
  defaultTrayMenuConfig,
  describeTraySystemRow,
  describeTrayToolRow,
  insertTraySeparator,
  MAX_INLINE_TRAY_TOOLS,
  MORE_TRAY_TOOLS_SYMBOL,
  moveTrayMenuItem,
  normalizeTrayMenuItems,
  removeTrayMenuItem,
  resolveEffectiveTrayClickMode,
  resolveTrayOnClick,
  sanitizeTrayMenuShortcut,
  shouldSuppressTrayLauncherReopen,
  TRAY_MENU_CONFIG_VERSION,
  TRAY_MENU_STORAGE_KEY,
  TRAY_SYSTEM_ACTION_SYMBOLS,
  TRAY_TOOL_SYMBOLS,
  traySystemActionSymbol,
  trayToolSymbol,
} from '../app/trayMenuCore.ts';
import { resolveSettingsPage } from '../app/settingsSearch.ts';

function makeContext(overrides = {}) {
  const ranSystem = [];
  const ranTools = [];
  const ctx = {
    appReady: true,
    quickToolsEnabled: true,
    launcherShortcut: 'alt+space',
    updateState: 'hidden',
    tools: [
      {
        key: 'screenshot-ui/tool/capture',
        title: 'Capture a screen region',
        pluginTitle: 'Screenshot',
        shortcut: 'mod+shift+a',
      },
      {
        key: 'clipboard-history-ui/tool/history',
        title: 'Clipboard history',
        pluginTitle: 'Clipboard history',
      },
      {
        key: 'quick-notes-ui/tool/notes',
        title: 'Notes',
        pluginTitle: 'Notes',
      },
    ],
    systemLabel: (id) => `label:${id}`,
    updateLabel: (state) => `update:${state}`,
    runSystem: (id) => ranSystem.push(id),
    runTool: (key) => ranTools.push(key),
    ...overrides,
  };
  return { ctx, ranSystem, ranTools };
}

test('default clickMode is menu on macOS and focus on Windows and Linux', () => {
  assert.equal(defaultTrayClickMode('macos'), 'menu');
  assert.equal(defaultTrayClickMode('windows'), 'focus');
  assert.equal(defaultTrayClickMode('linux'), 'focus');

  assert.equal(defaultTrayMenuConfig('macos').clickMode, 'menu');
  assert.equal(defaultTrayMenuConfig('windows').clickMode, 'focus');
  assert.equal(defaultTrayMenuConfig('linux').clickMode, 'focus');
  assert.equal(defaultTrayMenuConfig('macos').version, TRAY_MENU_CONFIG_VERSION);
});

test('normalizeTrayMenuItems enforces system.quit, deduplicates, strips invalid entries, and collapses separators', () => {
  const normalized = normalizeTrayMenuItems([
    { kind: 'separator', id: 'lead' },
    { kind: 'system', id: 'unknown-action' },
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 'dup' },
    { kind: 'separator', id: 'dup' },
    { kind: 'tool', key: '  ' },
    { kind: 'tool', key: 'screenshot-ui/tool/capture' },
    { kind: 'tool', key: 'screenshot-ui/tool/capture' },
    { kind: 'separator', id: 'trail' },
    null,
    42,
  ]);

  assert.deepEqual(normalized, [
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 'dup' },
    { kind: 'tool', key: 'screenshot-ui/tool/capture' },
    { kind: 'system', id: 'quit' },
  ]);
});

test('normalizeTrayMenuItems guarantees unique separator IDs even when payload reuses an ID', () => {
  const normalized = normalizeTrayMenuItems([
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 's' },
    { kind: 'system', id: 'settings' },
    { kind: 'separator', id: 's' },
    { kind: 'system', id: 'quit' },
  ]);
  const sepIds = normalized.filter((e) => e.kind === 'separator').map((e) => e.id);
  assert.equal(sepIds.length, 2);
  assert.notEqual(sepIds[0], sepIds[1]);
});

test('resolveSettingsPage resolves cross-plugin quickTools route on initial mount', () => {
  const settingsInstance = ['settings-ui'];
  const workbenchInstance = ['workbench-ui'];
  const pages = [
    { id: 'general', instance: settingsInstance },
    { id: 'connections', instance: settingsInstance },
    { id: 'quickTools', instance: workbenchInstance },
  ];
  const sameInstance = (a, b) => a.length === b.length && a.every((v, i) => v === b[i]);

  // Cold start or remote-to-local switch requests quickTools stamped with settings-ui's instance.
  const requested = { instance: settingsInstance, id: 'quickTools' };
  const resolved = resolveSettingsPage(
    pages,
    requested,
    (page) => page.id === requested.id && sameInstance(page.instance, requested.instance),
  );
  assert.equal(resolved?.id, 'quickTools');
  assert.deepEqual(resolved?.instance, workbenchInstance);

  // Exact same-instance route still takes precedence when multiple contributions share an id.
  const duplicatePages = [
    { id: 'general', instance: workbenchInstance },
    { id: 'general', instance: settingsInstance },
  ];
  const exactReq = { instance: settingsInstance, id: 'general' };
  const exactResolved = resolveSettingsPage(
    duplicatePages,
    exactReq,
    (page) => page.id === exactReq.id && sameInstance(page.instance, exactReq.instance),
  );
  assert.deepEqual(exactResolved?.instance, settingsInstance);

  // Unknown id returns undefined so caller falls back to defaultRoute.
  const missingReq = { instance: settingsInstance, id: 'nonexistent' };
  assert.equal(
    resolveSettingsPage(
      pages,
      missingReq,
      (page) => page.id === missingReq.id && sameInstance(page.instance, missingReq.instance),
    ),
    undefined,
  );
});

test('system.quit can be reordered freely but can never be removed', () => {
  let items = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'quit' },
  ];

  // Move quit to top
  items = moveTrayMenuItem(items, 2, -1);
  items = moveTrayMenuItem(items, 1, -1);
  assert.equal(items[0].id, 'quit');

  // Attempt to remove quit at index 0 -> protected no-op
  const afterRemoveQuit = removeTrayMenuItem(items, 0);
  assert.deepEqual(afterRemoveQuit, items);

  // Removing every other item still leaves quit intact
  const afterRemoveOthers = removeTrayMenuItem(removeTrayMenuItem(items, 2), 1);
  assert.deepEqual(afterRemoveOthers, [{ kind: 'system', id: 'quit' }]);
});

test('addTrayMenuItem inserts before trailing quit and prevents duplicates', () => {
  const base = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'quit' },
  ];
  const added = addTrayMenuItem(base, { kind: 'tool', key: 'calculator-ui/tool/calc' });
  assert.deepEqual(added, [
    { kind: 'system', id: 'open-maka' },
    { kind: 'tool', key: 'calculator-ui/tool/calc' },
    { kind: 'system', id: 'quit' },
  ]);

  const dup = addTrayMenuItem(added, { kind: 'tool', key: 'calculator-ui/tool/calc' });
  assert.deepEqual(dup, added);
});

test('separator insertion and removal collapse orphaned dividers cleanly', () => {
  const base = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'quit' },
  ];
  assert.equal(canInsertTraySeparator(base), true);
  const withSep1 = insertTraySeparator(base);
  assert.equal(withSep1.length, 4);
  assert.equal(withSep1[2].kind, 'separator');

  const withSep2 = insertTraySeparator(withSep1);
  assert.equal(withSep2.length, 5);
  assert.equal(withSep2[1].kind, 'separator');
  assert.equal(canInsertTraySeparator(withSep2), false);

  // Removing middle item collapses two adjacent separators into one
  const afterRemoveMiddle = removeTrayMenuItem(withSep2, 2);
  assert.equal(afterRemoveMiddle.filter((e) => e.kind === 'separator').length, 1);
  assert.equal(afterRemoveMiddle[0].id, 'open-maka');
  assert.equal(afterRemoveMiddle[2].id, 'quit');
});

test('buildNativeTrayMenu falls back cleanly before app is ready', () => {
  const defaults = defaultTrayMenuConfig('macos').items;
  const { ctx, ranSystem } = makeContext({ appReady: false });
  const menu = buildNativeTrayMenu(defaults, ctx);
  assert.deepEqual(
    menu.map((item) => ('type' in item ? '---' : item.label)),
    ['label:open-maka', '---', 'label:quit'],
  );
  menu[0].onSelect();
  menu[2].onSelect();
  assert.deepEqual(ranSystem, ['open-maka', 'quit']);
});

test('buildNativeTrayMenu hides quick tools when disabled while keeping config intact and collapsing separators', () => {
  const defaults = defaultTrayMenuConfig('macos').items;
  const { ctx } = makeContext({ quickToolsEnabled: false });
  const menu = buildNativeTrayMenu(defaults, ctx);

  assert.deepEqual(
    menu.map((item) => ('type' in item ? '---' : item.label)),
    [
      'label:open-maka',
      'label:new-conversation',
      '---',
      'label:settings',
      'label:customize-menu',
      'label:quit',
    ],
  );
  // Saved config still keeps the configured quick tool entries
  assert.equal(
    defaults.some((item) => item.kind === 'tool'),
    true,
  );
});

test('buildNativeTrayMenu renders available quick tools with shortcuts and dispatches callbacks', () => {
  const defaults = defaultTrayMenuConfig('macos').items;
  const { ctx, ranSystem, ranTools } = makeContext({
    tools: [
      {
        key: 'screenshot-ui/tool/capture',
        title: 'Capture a screen region',
        shortcut: 'mod+shift+a',
      },
      // clipboard-history omitted to simulate disabled or unsupported platform tool
      {
        key: 'quick-notes-ui/tool/notes',
        title: 'Notes',
      },
    ],
  });
  const menu = buildNativeTrayMenu(defaults, ctx);
  assert.deepEqual(
    menu.map((item) =>
      'type' in item ? '---' : { label: item.label, shortcut: item.shortcut ?? null },
    ),
    [
      { label: 'label:open-maka', shortcut: null },
      { label: 'label:new-conversation', shortcut: null },
      { label: 'label:quick-launcher', shortcut: 'alt+space' },
      '---',
      { label: 'Capture a screen region', shortcut: 'mod+shift+a' },
      { label: 'Notes', shortcut: null },
      '---',
      { label: 'label:settings', shortcut: 'mod+,' },
      { label: 'label:customize-menu', shortcut: null },
      { label: 'label:quit', shortcut: null },
    ],
  );

  menu[4].onSelect();
  menu[8].onSelect();
  assert.deepEqual(ranTools, ['screenshot-ui/tool/capture']);
  assert.deepEqual(ranSystem, ['customize-menu']);
});

test('buildNativeTrayMenu reflects update states including disabled installing state', () => {
  const items = [
    { kind: 'system', id: 'check-updates' },
    { kind: 'system', id: 'quit' },
  ];

  const hidden = buildNativeTrayMenu(items, makeContext({ updateState: 'hidden' }).ctx);
  assert.deepEqual(
    hidden.map((i) => i.label),
    ['label:quit'],
  );

  const ready = buildNativeTrayMenu(items, makeContext({ updateState: 'ready' }).ctx);
  assert.equal(ready[0].label, 'update:ready');
  assert.equal(ready[0].disabled, undefined);

  const installing = buildNativeTrayMenu(items, makeContext({ updateState: 'installing' }).ctx);
  assert.equal(installing[0].label, 'update:installing');
  assert.equal(installing[0].disabled, true);
  assert.equal(installing[0].onSelect, undefined);
});

test('moveTrayMenuItem preserves separator invariants and keeps items reorderable across dividers', () => {
  const singleGroups = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'quit' },
  ];
  // Separator cannot move to leading or trailing positions
  assert.equal(canMoveTrayMenuItem(singleGroups, 1, -1), false);
  assert.equal(canMoveTrayMenuItem(singleGroups, 1, 1), false);
  assert.deepEqual(moveTrayMenuItem(singleGroups, 1, -1), singleGroups);
  assert.deepEqual(moveTrayMenuItem(singleGroups, 1, 1), singleGroups);

  // Non-separator items can still reorder across a single-item group boundary
  assert.equal(canMoveTrayMenuItem(singleGroups, 0, 1), true);
  assert.deepEqual(moveTrayMenuItem(singleGroups, 0, 1), [
    { kind: 'system', id: 'quit' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'open-maka' },
  ]);

  // Separator cannot become adjacent to another separator, but can move into a valid slot
  const multiGroups = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'maka-baka' },
    { kind: 'separator', id: 'sep-2' },
    { kind: 'system', id: 'quit' },
  ];
  assert.equal(canMoveTrayMenuItem(multiGroups, 1, -1), false);
  assert.equal(canMoveTrayMenuItem(multiGroups, 1, 1), true);
  const movedSep = moveTrayMenuItem(multiGroups, 1, 1);
  assert.deepEqual(movedSep, [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'settings' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'maka-baka' },
    { kind: 'separator', id: 'sep-2' },
    { kind: 'system', id: 'quit' },
  ]);
  // Now sep-1 cannot move down next to sep-2, and sep-2 cannot move up next to sep-1
  assert.equal(canMoveTrayMenuItem(movedSep, 2, 1), false);
  assert.equal(canMoveTrayMenuItem(movedSep, 4, -1), false);

  // Invariant: every possible move keeps normalizeTrayMenuItems(next) === next
  for (const list of [singleGroups, multiGroups, movedSep, defaultTrayMenuConfig('macos').items]) {
    for (let i = 0; i < list.length; i += 1) {
      for (const delta of [-1, 1]) {
        const next = moveTrayMenuItem(list, i, delta);
        assert.deepEqual(normalizeTrayMenuItems(next), next);
      }
    }
  }
});

test('sanitizeTrayMenuShortcut matches Shortcut::parse and buildNativeTrayMenu strips invalid shortcuts', () => {
  assert.equal(sanitizeTrayMenuShortcut('mod+,', 'macos'), 'mod+,');
  assert.equal(sanitizeTrayMenuShortcut('alt+space', 'macos'), 'alt+space');
  assert.equal(sanitizeTrayMenuShortcut('ctrl+shift+f12', 'windows'), 'ctrl+shift+f12');
  assert.equal(sanitizeTrayMenuShortcut('option+plus', 'macos'), 'option+plus');

  // Platform-sensitive duplicate modifier checks (mod === meta on macOS, ctrl on Windows/Linux)
  assert.equal(sanitizeTrayMenuShortcut('mod+cmd+a', 'macos'), undefined);
  assert.equal(sanitizeTrayMenuShortcut('mod+cmd+a', 'windows'), 'mod+cmd+a');
  assert.equal(sanitizeTrayMenuShortcut('mod+ctrl+a', 'windows'), undefined);
  assert.equal(sanitizeTrayMenuShortcut('mod+ctrl+a', 'macos'), 'mod+ctrl+a');

  // Invalid syntax / shifted / non-ASCII / out-of-range function keys
  for (const bad of [
    '',
    'mod+k mod+s',
    '+',
    'mod++',
    'mod+',
    'unknown+a',
    'shift+!',
    'cmd+f0',
    'cmd+f25',
    'cmd+中',
  ]) {
    assert.equal(sanitizeTrayMenuShortcut(bad, 'macos'), undefined, `expected ${bad} rejected`);
  }

  const items = [
    { kind: 'system', id: 'quick-launcher' },
    { kind: 'tool', key: 'screenshot-ui/tool/capture' },
    { kind: 'system', id: 'quit' },
  ];
  const { ctx } = makeContext({
    os: 'macos',
    launcherShortcut: 'mod+k mod+s',
    tools: [
      {
        key: 'screenshot-ui/tool/capture',
        title: 'Capture a screen region',
        shortcut: 'shift+!',
      },
    ],
  });
  const menu = buildNativeTrayMenu(items, ctx);
  assert.equal(menu[0].shortcut, undefined);
  assert.equal(menu[1].shortcut, undefined);
});

test('resolveEffectiveTrayClickMode and resolveTrayOnClick separate left-click actions from native menu mode', () => {
  assert.equal(
    resolveEffectiveTrayClickMode('menu', { appReady: true, quickToolsEnabled: true }),
    'menu',
  );
  assert.equal(
    resolveEffectiveTrayClickMode('focus', { appReady: false, quickToolsEnabled: false }),
    'focus',
  );
  assert.equal(
    resolveEffectiveTrayClickMode('quick-launcher', { appReady: true, quickToolsEnabled: true }),
    'quick-launcher',
  );
  assert.equal(
    resolveEffectiveTrayClickMode('quick-launcher', { appReady: false, quickToolsEnabled: true }),
    'menu',
  );
  assert.equal(
    resolveEffectiveTrayClickMode('quick-launcher', { appReady: true, quickToolsEnabled: false }),
    'menu',
  );

  let windowClicks = 0;
  let launcherClicks = 0;
  const makeOnClick = (mode, overrides = {}) =>
    resolveTrayOnClick(mode, {
      appReady: true,
      quickToolsEnabled: true,
      toggleWindow: () => {
        windowClicks += 1;
      },
      toggleLauncher: () => {
        launcherClicks += 1;
      },
      ...overrides,
    });

  // menu mode omits onClick so macOS NSStatusItem keeps native press-drag-release menu tracking
  assert.equal(makeOnClick('menu'), undefined);

  // focus mode binds toggleWindow on primary click
  const focusClick = makeOnClick('focus');
  assert.equal(typeof focusClick, 'function');
  focusClick();
  assert.equal(windowClicks, 1);
  assert.equal(launcherClicks, 0);

  // quick-launcher mode binds toggleLauncher when ready and enabled
  const launcherClick = makeOnClick('quick-launcher');
  assert.equal(typeof launcherClick, 'function');
  launcherClick();
  assert.equal(windowClicks, 1);
  assert.equal(launcherClicks, 1);

  // quick-launcher falls back to omitting onClick (native menu) when unavailable
  assert.equal(makeOnClick('quick-launcher', { quickToolsEnabled: false }), undefined);
  assert.equal(makeOnClick('quick-launcher', { appReady: false }), undefined);
});

test('activateTrayMainWindow toggles only on macOS and always focuses on Windows and Linux', () => {
  const macCases = [
    { state: null, expected: 'focus' },
    { state: { visible: false, minimized: false, focused: false }, expected: 'focus' },
    { state: { visible: false, minimized: true, focused: false }, expected: 'focus' },
    { state: { visible: true, minimized: false, focused: false }, expected: 'focus' },
    { state: { visible: true, minimized: true, focused: true }, expected: 'focus' },
    { state: { visible: true, minimized: false, focused: true }, expected: 'hide' },
  ];

  for (const { state, expected } of macCases) {
    const calls = [];
    activateTrayMainWindow(
      {
        state: () => state,
        focus: () => calls.push('focus'),
        hide: () => calls.push('hide'),
      },
      'macos',
    );
    assert.deepEqual(calls, [expected]);
  }

  // Linux (D-Bus Activate) and Windows (NIN_SELECT / NIN_KEYSELECT) always focus rather than hide
  for (const os of ['windows', 'linux']) {
    let stateRead = false;
    const calls = [];
    activateTrayMainWindow(
      {
        state: () => {
          stateRead = true;
          return { visible: true, minimized: false, focused: true };
        },
        focus: () => calls.push('focus'),
        hide: () => calls.push('hide'),
      },
      os,
    );
    assert.deepEqual(calls, ['focus']);
    assert.equal(stateRead, false);
  }
});

test('shouldSuppressTrayLauncherReopen prevents immediate reopen after blur-dismissed tray click', () => {
  assert.equal(shouldSuppressTrayLauncherReopen(null, 1000), false);
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 1000), true);
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 1050), true);
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 1250), true);
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 1350), false);
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 2000), false);
  // Wall-clock moving backwards never falsely suppresses
  assert.equal(shouldSuppressTrayLauncherReopen(1000, 999), false);
});

test('default tray menu includes restart above quit and gates it by canRestart and update installation', () => {
  const defaults = defaultTrayMenuConfig('macos').items;
  const restartIndex = defaults.findIndex(
    (item) => item.kind === 'system' && item.id === 'restart',
  );
  const quitIndex = defaults.findIndex((item) => item.kind === 'system' && item.id === 'quit');
  assert.ok(restartIndex >= 0);
  assert.equal(restartIndex, quitIndex - 1);

  // Available even before appReady when host supports restart
  const preReady = makeContext({ appReady: false, canRestart: true });
  const preReadyMenu = buildNativeTrayMenu(defaults, preReady.ctx);
  assert.deepEqual(
    preReadyMenu.map((item) => ('type' in item ? '---' : item.label)),
    ['label:open-maka', '---', 'label:restart', 'label:quit'],
  );
  preReadyMenu[2].onSelect();
  assert.deepEqual(preReady.ranSystem, ['restart']);

  // Disabled while an update installation is in flight
  const installing = makeContext({ canRestart: true, updateState: 'installing' });
  const installingMenu = buildNativeTrayMenu(defaults, installing.ctx);
  const restartItem = installingMenu.find(
    (item) => 'label' in item && item.label === 'label:restart',
  );
  assert.deepEqual(restartItem, {
    label: 'label:restart',
    symbol: TRAY_SYSTEM_ACTION_SYMBOLS.restart,
    disabled: true,
  });

  // Preserved by normalizeTrayMenuItems and removable/reorderable like other non-protected items
  const normalized = normalizeTrayMenuItems([
    { kind: 'system', id: 'restart' },
    { kind: 'system', id: 'quit' },
  ]);
  assert.deepEqual(normalized, [
    { kind: 'system', id: 'restart' },
    { kind: 'system', id: 'quit' },
  ]);
  assert.deepEqual(removeTrayMenuItem(normalized, 0), [{ kind: 'system', id: 'quit' }]);
});

test('createTrayMenuStore upgrades legacy maka-bot and bot quick tool keys in place once', async () => {
  const saved = new Map();
  let writes = 0;
  saved.set(
    TRAY_MENU_STORAGE_KEY,
    JSON.stringify({
      version: TRAY_MENU_CONFIG_VERSION,
      clickMode: 'menu',
      items: [
        { kind: 'system', id: 'maka-bot' },
        { kind: 'tool', key: 'quick-chat-ui/tool/bot' },
        { kind: 'tool', key: 'conversations-ui/quickConversations/bot' },
        { kind: 'system', id: 'quit' },
      ],
    }),
  );
  const storage = {
    async getItem(key) {
      return saved.get(key) ?? null;
    },
    async setItem(key, value) {
      writes += 1;
      saved.set(key, value);
    },
  };

  const store = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await store.initialize();
  await store.whenIdle();

  assert.equal(writes, 1);
  assert.deepEqual(store.items(), [
    { kind: 'system', id: 'maka-baka' },
    { kind: 'tool', key: 'quick-chat-ui/tool/baka' },
    { kind: 'system', id: 'quit' },
  ]);
  const persisted = JSON.parse(saved.get(TRAY_MENU_STORAGE_KEY));
  assert.deepEqual(persisted.items, store.items());

  // Second boot does not rewrite already-upgraded preferences and runtime normalizer rejects legacy id.
  const store2 = createTrayMenuStore({ storage, os: 'macos', supported: true });
  await store2.initialize();
  await store2.whenIdle();
  assert.equal(writes, 1);
  assert.deepEqual(normalizeTrayMenuItems([{ kind: 'system', id: 'maka-bot' }]), [
    { kind: 'system', id: 'quit' },
  ]);
});

test('addTrayMenuItem inserts tools at the end of the quick-tools group or after the first separator', () => {
  const defaults = defaultTrayMenuConfig('macos').items;
  const addedToToolGroup = addTrayMenuItem(defaults, {
    kind: 'tool',
    key: 'calculator-ui/tool/calc',
  });
  const notesIndex = addedToToolGroup.findIndex(
    (entry) => entry.kind === 'tool' && entry.key === 'quick-notes-ui/tool/notes',
  );
  const calcIndex = addedToToolGroup.findIndex(
    (entry) => entry.kind === 'tool' && entry.key === 'calculator-ui/tool/calc',
  );
  const sep2Index = addedToToolGroup.findIndex(
    (entry) => entry.kind === 'separator' && entry.id === 'sep-2',
  );
  assert.equal(calcIndex, notesIndex + 1);
  assert.ok(calcIndex < sep2Index, 'new tool must stay above the application-management separator');

  // When no tools exist yet, insert right after the first separator instead of above Quit.
  const noTools = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'new-conversation' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'quit' },
  ];
  assert.deepEqual(addTrayMenuItem(noTools, { kind: 'tool', key: 'calculator-ui/tool/calc' }), [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'new-conversation' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'tool', key: 'calculator-ui/tool/calc' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'quit' },
  ]);

  // System actions still insert right above trailing Quit.
  assert.deepEqual(addTrayMenuItem(noTools, { kind: 'system', id: 'check-updates' }), [
    { kind: 'system', id: 'open-maka' },
    { kind: 'system', id: 'new-conversation' },
    { kind: 'separator', id: 'sep-1' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'check-updates' },
    { kind: 'system', id: 'quit' },
  ]);
});

test('buildNativeTrayMenu collapses visible quick tools beyond 5 into More quick tools submenu', () => {
  const sevenTools = Array.from({ length: 7 }, (_, i) => ({
    key: `plugin-${i + 1}/tool/run`,
    title: `Tool ${i + 1}`,
    shortcut: i === 5 ? 'mod+shift+6' : undefined,
  }));
  const items = [
    { kind: 'system', id: 'open-maka' },
    { kind: 'separator', id: 'sep-1' },
    ...sevenTools.map((tool) => ({ kind: 'tool', key: tool.key })),
    { kind: 'separator', id: 'sep-2' },
    { kind: 'system', id: 'settings' },
    { kind: 'system', id: 'quit' },
  ];

  // Exactly 5 visible tools stay inline without a submenu.
  const five = makeContext({ tools: sevenTools.slice(0, MAX_INLINE_TRAY_TOOLS) });
  const fiveMenu = buildNativeTrayMenu(items, five.ctx);
  assert.equal(
    fiveMenu.some((item) => 'submenu' in item && item.submenu),
    false,
  );
  assert.deepEqual(
    fiveMenu.map((item) => ('type' in item ? '---' : item.label)),
    [
      'label:open-maka',
      '---',
      'Tool 1',
      'Tool 2',
      'Tool 3',
      'Tool 4',
      'Tool 5',
      '---',
      'label:settings',
      'label:quit',
    ],
  );

  // 7 visible tools keep 5 inline and move tools 6-7 into the More quick tools submenu.
  const seven = makeContext({
    tools: sevenTools,
    moreToolsLabel: 'More quick tools',
  });
  const sevenMenu = buildNativeTrayMenu(items, seven.ctx);
  assert.deepEqual(
    sevenMenu.map((item) => ('type' in item ? '---' : item.label)),
    [
      'label:open-maka',
      '---',
      'Tool 1',
      'Tool 2',
      'Tool 3',
      'Tool 4',
      'Tool 5',
      'More quick tools',
      '---',
      'label:settings',
      'label:quit',
    ],
  );
  const more = sevenMenu[7];
  assert.equal(more.symbol, MORE_TRAY_TOOLS_SYMBOL);
  assert.equal(more.submenu.length, 2);
  assert.equal(more.submenu[0].label, 'Tool 6');
  assert.equal(more.submenu[0].shortcut, 'mod+shift+6');
  assert.equal(more.submenu[1].label, 'Tool 7');
  more.submenu[0].onSelect();
  more.submenu[1].onSelect();
  assert.deepEqual(seven.ranTools, ['plugin-6/tool/run', 'plugin-7/tool/run']);

  // maxInlineTools === 0 anchors the More quick tools submenu at the first visible tool slot,
  // keeping it in the quick-tools group rather than dropping it above Quit.
  const zeroInline = makeContext({
    tools: sevenTools.slice(0, 2),
    maxInlineTools: 0,
    moreToolsLabel: 'More quick tools',
  });
  const zeroInlineMenu = buildNativeTrayMenu(items, zeroInline.ctx);
  assert.deepEqual(
    zeroInlineMenu.map((item) => ('type' in item ? '---' : item.label)),
    ['label:open-maka', '---', 'More quick tools', '---', 'label:settings', 'label:quit'],
  );
  assert.deepEqual(
    zeroInlineMenu[2].submenu.map((item) => item.label),
    ['Tool 1', 'Tool 2'],
  );

  // macOS attaches consistent monochrome SF Symbols to inline and overflow quick tools too.
  assert.equal(sevenMenu[2].symbol, DEFAULT_TRAY_TOOL_SYMBOL);
  assert.equal(more.submenu[0].symbol, DEFAULT_TRAY_TOOL_SYMBOL);
  assert.equal(
    trayToolSymbol('screenshot-ui/tool/capture', 'macos'),
    TRAY_TOOL_SYMBOLS['screenshot-ui/tool/capture'],
  );
  assert.equal(trayToolSymbol('community/tool/custom', 'macos'), DEFAULT_TRAY_TOOL_SYMBOL);
  assert.equal(trayToolSymbol('screenshot-ui/tool/capture', 'windows'), undefined);

  // Non-macOS omits SF Symbols on system items, tools, and submenu.
  const winMenu = buildNativeTrayMenu(items, makeContext({ os: 'windows', tools: sevenTools }).ctx);
  assert.equal(winMenu[0].symbol, undefined);
  assert.equal(winMenu[2].symbol, undefined);
  assert.equal(winMenu[7].symbol, undefined);
  assert.equal(winMenu[7].submenu[0].symbol, undefined);
  assert.equal(traySystemActionSymbol('settings', 'macos'), 'gearshape');
  assert.equal(traySystemActionSymbol('settings', 'windows'), undefined);
});

test('tray menu row descriptors separate status badges, shortcuts, and subtitles without middle-dot joins', () => {
  const sysLabels = {
    hidden: 'Hidden',
    alwaysKept: 'Always kept in the menu',
    quickToolsOff: 'Quick tools are turned off',
    updatesUnavailable: 'Updates are unavailable',
    restartUnavailable: 'Restart is unavailable',
  };
  assert.deepEqual(
    describeTraySystemRow({
      id: 'settings',
      quickToolsEnabled: true,
      updatesAvailable: true,
      canRestart: true,
      shortcut: '⌘,',
      labels: sysLabels,
    }),
    { shortcut: '⌘,', hidden: false },
  );
  assert.deepEqual(
    describeTraySystemRow({
      id: 'quick-launcher',
      quickToolsEnabled: false,
      updatesAvailable: true,
      canRestart: true,
      shortcut: '⌥Space',
      labels: sysLabels,
    }),
    {
      subtitle: 'Quick tools are turned off',
      statusBadge: 'Hidden',
      hidden: true,
    },
  );
  assert.deepEqual(
    describeTraySystemRow({
      id: 'quit',
      quickToolsEnabled: true,
      updatesAvailable: true,
      canRestart: true,
      labels: sysLabels,
    }),
    { subtitle: 'Always kept in the menu', hidden: false },
  );

  const toolLabels = {
    hidden: 'Hidden',
    quickToolsOff: 'Quick tools are turned off',
    toolUnavailable: 'Tool is unavailable',
  };
  assert.deepEqual(
    describeTrayToolRow({
      quickToolsEnabled: true,
      tool: { title: 'Capture a screen region', pluginTitle: 'Screenshot' },
      shortcut: '⌘⇧A',
      labels: toolLabels,
    }),
    { subtitle: 'Screenshot', shortcut: '⌘⇧A', hidden: false },
  );
  // Hides redundant pluginTitle when identical to title.
  assert.deepEqual(
    describeTrayToolRow({
      quickToolsEnabled: true,
      tool: { title: 'Notes', pluginTitle: 'Notes' },
      shortcut: undefined,
      labels: toolLabels,
    }),
    { subtitle: undefined, shortcut: undefined, hidden: false },
  );
  assert.deepEqual(
    describeTrayToolRow({
      quickToolsEnabled: true,
      tool: undefined,
      labels: toolLabels,
    }),
    { subtitle: 'Tool is unavailable', statusBadge: 'Hidden', hidden: true },
  );

  assert.equal(
    countVisibleTrayTools(
      defaultTrayMenuConfig('macos').items,
      true,
      new Set(['screenshot-ui/tool/capture', 'quick-notes-ui/tool/notes']),
    ),
    2,
  );
  assert.equal(
    countVisibleTrayTools(
      defaultTrayMenuConfig('macos').items,
      false,
      new Set(['screenshot-ui/tool/capture']),
    ),
    0,
  );
});

test('buildNativeTrayMenu attaches and syncs floating Baka hide/show toggle cleanly', () => {
  let toggles = 0;
  const defaultItems = defaultTrayMenuConfig('macos').items;

  // Omitted when floating capsule is not in hideable standby state.
  const withoutCapsule = buildNativeTrayMenu(
    defaultItems,
    makeContext({ floatingCapsule: null }).ctx,
  );
  assert.equal(
    withoutCapsule.some((item) => !('type' in item) && item.label.includes('floating Baka')),
    false,
  );

  // Visible standby: inserted right after top navigation items before first separator.
  const visibleMenu = buildNativeTrayMenu(
    defaultItems,
    makeContext({
      floatingCapsule: {
        hidden: false,
        label: 'Hide floating Baka',
        toggle: () => {
          toggles += 1;
        },
      },
    }).ctx,
  );
  const hideIndex = visibleMenu.findIndex(
    (item) => !('type' in item) && item.label === 'Hide floating Baka',
  );
  assert.equal(hideIndex, 3);
  assert.equal(visibleMenu[hideIndex].symbol, FLOATING_CAPSULE_HIDE_SYMBOL);
  assert.deepEqual(visibleMenu[hideIndex + 1], { type: 'separator' });
  visibleMenu[hideIndex].onSelect?.();
  assert.equal(toggles, 1);

  // Hidden standby: updates label and SF Symbol to show action; Windows omits macOS symbols.
  const hiddenMac = buildNativeTrayMenu(
    defaultItems,
    makeContext({
      floatingCapsule: {
        hidden: true,
        label: 'Show floating Baka',
        toggle: () => {
          toggles += 1;
        },
      },
    }).ctx,
  );
  const showItem = hiddenMac[3];
  assert.equal(showItem.label, 'Show floating Baka');
  assert.equal(showItem.symbol, FLOATING_CAPSULE_SHOW_SYMBOL);
  showItem.onSelect?.();
  assert.equal(toggles, 2);

  const hiddenWin = buildNativeTrayMenu(
    defaultItems,
    makeContext({
      os: 'windows',
      floatingCapsule: {
        hidden: true,
        label: 'Show floating Baka',
        toggle: () => {},
      },
    }).ctx,
  );
  assert.equal(hiddenWin[3].label, 'Show floating Baka');
  assert.equal('symbol' in hiddenWin[3], false);

  // Anchors immediately after maka-baka when present, and falls back to top when only quit exists.
  const withBaka = buildNativeTrayMenu(
    [
      { kind: 'system', id: 'open-maka' },
      { kind: 'system', id: 'maka-baka' },
      { kind: 'system', id: 'quit' },
    ],
    makeContext({
      floatingCapsule: { hidden: false, label: 'Hide floating Baka', toggle: () => {} },
    }).ctx,
  );
  assert.deepEqual(
    withBaka.map((item) => item.label),
    ['label:open-maka', 'label:maka-baka', 'Hide floating Baka', 'label:quit'],
  );

  const quitOnly = buildNativeTrayMenu(
    [{ kind: 'system', id: 'quit' }],
    makeContext({
      floatingCapsule: { hidden: true, label: 'Show floating Baka', toggle: () => {} },
    }).ctx,
  );
  assert.deepEqual(
    quitOnly.map((item) => item.label),
    ['Show floating Baka', 'label:quit'],
  );

  // Hidden while app is not ready.
  const notReady = buildNativeTrayMenu(
    defaultItems,
    makeContext({
      appReady: false,
      floatingCapsule: { hidden: false, label: 'Hide floating Baka', toggle: () => {} },
    }).ctx,
  );
  assert.equal(
    notReady.some((item) => !('type' in item) && item.label === 'Hide floating Baka'),
    false,
  );
});
