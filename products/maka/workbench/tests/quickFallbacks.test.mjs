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
  applyFallbackPrefs,
  buildSearchSections,
  collectFallbacks,
  createFallbackPrefsBridgeState,
  createFallbackPrefsController,
  DEFAULT_FALLBACK_PREFS,
  FALLBACK_PREFS_STORAGE_KEY,
  fallbackKey,
  fallbackPreferenceKey,
  hasCustomFallbackOrder,
  moveFallbackItem,
  orderFallbackEntries,
  parseFallbackPrefs,
  reorderVisibleFallbackKeys,
  resetFallbackOrder,
  resetFallbackPrefs,
  serializeFallbackPrefs,
  toggleFallbackDisabled,
} from '../app/quick-fallbacks.ts';
import { selectedRowIndex } from '../app/quick-results.ts';

test('collectFallbacks separates bar/row/mod+enter and keeps deterministic default tool order', () => {
  const seenQueries = [];
  const collected = collectFallbacks(
    [
      {
        toolPath: 'quick-chat-ui/tool',
        packageId: 'maka.quick-chat',
        toolId: 'tool',
        tool: { name: 'Quick Chat' },
        fallbacks: (q) => {
          seenQueries.push(['chat', q]);
          return [{ id: 'ask-maka', title: 'Ask Maka', placement: 'row', run() {} }];
        },
      },
      {
        toolPath: 'web-search-ui/tool',
        packageId: 'community.web-search',
        toolId: 'tool',
        tool: { name: 'Web Search' },
        fallbacks: (q) => {
          seenQueries.push(['web', q]);
          return [
            {
              id: 'google',
              title: 'Search Google',
              icon: 'link',
              detail: `https://google.com/search?q=${q}`,
              placement: 'row',
              run() {},
            },
            {
              id: 'docs',
              title: 'Search Docs',
              icon: 'file',
              detail: `docs.example.com/${q}`,
              placement: 'row',
              run() {},
            },
          ];
        },
      },
      {
        toolPath: 'quick-qa-ui/tool',
        packageId: 'maka.quick-qa',
        toolId: 'tool',
        tool: { name: 'Quick Q&A' },
        fallbacks: (q) => {
          seenQueries.push(['qa', q]);
          return [
            { id: 'quick-question', title: 'Quick question', shortcut: 'mod+enter', run() {} },
            {
              id: 'secondary-bar',
              title: 'Secondary bar',
              placement: 'bar',
              shortcut: 'mod+enter',
              run() {},
            },
          ];
        },
      },
    ],
    'rust ownership',
  );

  assert.deepEqual(seenQueries, [
    ['chat', 'rust ownership'],
    ['qa', 'rust ownership'],
    ['web', 'rust ownership'],
  ]);
  assert.deepEqual(
    collected.row.map((entry) => entry.key),
    [
      'quick-chat-ui/tool/fallback/ask-maka',
      'web-search-ui/tool/fallback/google',
      'web-search-ui/tool/fallback/docs',
    ],
  );
  assert.deepEqual(
    collected.bar.map((entry) => entry.key),
    ['quick-qa-ui/tool/fallback/quick-question', 'quick-qa-ui/tool/fallback/secondary-bar'],
  );
  assert.equal(collected.modEnter?.key, 'quick-qa-ui/tool/fallback/quick-question');
});

test('collectFallbacks deduplicates duplicate stable keys within a tool while keeping identical ids across tools', () => {
  const collected = collectFallbacks(
    [
      {
        toolPath: 'tool-a/tool',
        tool: 'A',
        fallbacks: () => [
          { id: 'search', title: 'First A', placement: 'row', run() {} },
          { id: 'search', title: 'Duplicate A', placement: 'row', run() {} },
        ],
      },
      {
        toolPath: 'tool-b/tool',
        tool: 'B',
        fallbacks: () => [{ id: 'search', title: 'First B', placement: 'row', run() {} }],
      },
    ],
    'hello',
  );

  assert.deepEqual(
    collected.row.map((entry) => [entry.key, entry.fallback.title]),
    [
      [fallbackKey('tool-a/tool', 'search'), 'First A'],
      [fallbackKey('tool-b/tool', 'search'), 'First B'],
    ],
  );
});

test('buildSearchSections appends fallbacks after regular results and preserves key-pinned selection across result changes', () => {
  const results = [{ key: 'item/1' }, { key: 'item/2' }];
  const fallbacks = [
    { key: 'quick-chat-ui/tool/fallback/ask-maka' },
    { key: 'web-search-ui/tool/fallback/google' },
  ];
  const sections = buildSearchSections({
    results,
    fallbacks,
    fallbackTitle: 'Use "alpha" with…',
  });

  assert.deepEqual(
    sections.map((section) => ({
      key: section.key,
      title: section.title,
      start: section.start,
      count: section.rows.length,
    })),
    [
      { key: 'results', title: null, start: 0, count: 2 },
      { key: 'fallbacks', title: 'Use "alpha" with…', start: 2, count: 2 },
    ],
  );

  const rows = sections.flatMap((section) => section.rows);
  assert.equal(selectedRowIndex(rows, null), 0);

  const selection = { key: 'web-search-ui/tool/fallback/google', index: 3 };
  assert.equal(selectedRowIndex(rows, selection), 3);

  const shrunk = buildSearchSections({
    results: [{ key: 'item/1' }],
    fallbacks,
    fallbackTitle: 'Use "alpha" with…',
  }).flatMap((section) => section.rows);
  assert.equal(selectedRowIndex(shrunk, selection), 2);

  const promoted = buildSearchSections({
    results: [],
    fallbacks,
    fallbackTitle: 'Use "alpha" with…',
  });
  assert.equal(promoted.length, 1);
  assert.equal(promoted[0].start, 0);
  assert.equal(selectedRowIndex(promoted[0].rows, null), 0);
});

test('collectFallbacks always ranks Ask Maka before quick-library and third-party tools regardless of attached order', () => {
  const quickLibrary = {
    toolPath: 'quick-library-ui/links',
    packageId: 'maka.quick-library',
    toolId: 'links',
    tool: { name: 'Quick Links' },
    fallbacks: () => [
      { id: 'google', title: 'Google', icon: 'link', placement: 'row', run() {} },
      { id: 'github', title: 'GitHub', icon: 'link', placement: 'row', run() {} },
    ],
  };
  const thirdPartyA = {
    toolPath: 'acme-search-ui/search',
    packageId: 'acme.search',
    toolId: 'search',
    tool: { name: 'Acme Search' },
    fallbacks: () => [{ id: 'acme', title: 'Acme', icon: 'link', placement: 'row', run() {} }],
  };
  const thirdPartyZ = {
    toolPath: 'zebra-search-ui/search',
    packageId: 'zebra.search',
    toolId: 'search',
    tool: { name: 'Zebra Search' },
    fallbacks: () => [{ id: 'zebra', title: 'Zebra', icon: 'link', placement: 'row', run() {} }],
  };
  const quickChat = {
    toolPath: 'quick-chat-ui/tool',
    packageId: 'maka.quick-chat',
    toolId: 'tool',
    tool: { name: 'Quick Chat' },
    fallbacks: () => [{ id: 'ask-maka', title: 'Ask Maka', placement: 'row', run() {} }],
  };

  const expectedKeys = [
    'quick-chat-ui/tool/fallback/ask-maka',
    'quick-library-ui/links/fallback/google',
    'quick-library-ui/links/fallback/github',
    'acme-search-ui/search/fallback/acme',
    'zebra-search-ui/search/fallback/zebra',
  ];

  const orders = [
    [quickLibrary, thirdPartyZ, thirdPartyA, quickChat],
    [thirdPartyA, quickLibrary, quickChat, thirdPartyZ],
    [quickChat, quickLibrary, thirdPartyA, thirdPartyZ],
  ];

  for (const sources of orders) {
    const collected = collectFallbacks(sources, 'rust async');
    assert.deepEqual(
      collected.row.map((entry) => entry.key),
      expectedKeys,
    );
    assert.equal(selectedRowIndex(collected.row, null), 0);
    assert.equal(collected.row[0].fallback.id, 'ask-maka');
  }
});

test('fallbackPreferenceKey is stable across random instance UUID paths and avoids slash collisions', () => {
  const firstRun = fallbackPreferenceKey(
    {
      packageId: 'maka.quick-library',
      toolId: 'links',
      toolPath: '550e8400-e29b-41d4-a716-446655440000/links',
    },
    'google',
  );
  const secondRun = fallbackPreferenceKey(
    {
      packageId: 'maka.quick-library',
      toolId: 'links',
      toolPath: '9f8c7b6a-1234-4321-8888-111122223333/links',
    },
    'google',
  );
  assert.equal(firstRun, secondRun);
  assert.equal(firstRun, 'maka.quick-library/links/google');
  assert.ok(!firstRun.includes('550e8400'));
  assert.ok(!firstRun.includes('9f8c7b6a'));

  const slashA = fallbackPreferenceKey({ packageId: 'a/b', toolId: 'c' }, 'd');
  const slashB = fallbackPreferenceKey({ packageId: 'a', toolId: 'b/c' }, 'd');
  assert.notEqual(slashA, slashB);
});

test('parseFallbackPrefs recovers safely from empty, corrupted, wrong-version, or malformed payloads', () => {
  assert.equal(FALLBACK_PREFS_STORAGE_KEY, 'maka.quick-launcher.fallbacks');
  assert.deepEqual(parseFallbackPrefs(null), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(parseFallbackPrefs(undefined), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(parseFallbackPrefs('   '), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(parseFallbackPrefs('{not valid json'), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(parseFallbackPrefs('[]'), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(parseFallbackPrefs('"hello"'), DEFAULT_FALLBACK_PREFS);
  assert.deepEqual(
    parseFallbackPrefs(JSON.stringify({ version: 2, order: ['a'], disabled: ['b'] })),
    DEFAULT_FALLBACK_PREFS,
  );
  assert.deepEqual(
    parseFallbackPrefs(
      JSON.stringify({
        version: 1,
        order: ['a', '', 42, 'a', '  b  ', null],
        disabled: [true, 'x', 'x', '  '],
      }),
    ),
    {
      version: 1,
      order: ['a', 'b'],
      disabled: ['x'],
    },
  );
  assert.deepEqual(
    parseFallbackPrefs(JSON.stringify({ version: 1, order: 'bad', disabled: 123 })),
    {
      version: 1,
      order: [],
      disabled: [],
    },
  );

  const serialized = serializeFallbackPrefs({
    version: 1,
    order: ['k1', 'k1', 'k2'],
    disabled: ['k3', ''],
  });
  assert.deepEqual(parseFallbackPrefs(serialized), {
    version: 1,
    order: ['k1', 'k2'],
    disabled: ['k3'],
  });
});

test('applyFallbackPrefs reorders row fallbacks, appends new ones in deterministic default order, filters disabled rows, and keeps bar fallbacks intact', () => {
  const collected = collectFallbacks(
    [
      {
        toolPath: 'uuid-lib/links',
        packageId: 'maka.quick-library',
        toolId: 'links',
        tool: { name: 'Quick Links' },
        fallbacks: () => [
          { id: 'google', title: 'Google', icon: 'link', placement: 'row', run() {} },
          { id: 'github', title: 'GitHub', icon: 'link', placement: 'row', run() {} },
          { id: 'wiki', title: 'Wikipedia', icon: 'link', placement: 'row', run() {} },
        ],
      },
      {
        toolPath: 'uuid-qa/tool',
        packageId: 'maka.quick-qa',
        toolId: 'tool',
        tool: { name: 'Quick Q&A' },
        fallbacks: () => [
          {
            id: 'quick-question',
            title: 'Quick question',
            shortcut: 'mod+enter',
            run() {},
          },
        ],
      },
      {
        toolPath: 'uuid-chat/tool',
        packageId: 'maka.quick-chat',
        toolId: 'tool',
        tool: { name: 'Quick Chat' },
        fallbacks: () => [{ id: 'ask-maka', title: 'Ask Maka', placement: 'row', run() {} }],
      },
    ],
    'rust',
  );

  const askKey = 'maka.quick-chat/tool/ask-maka';
  const googleKey = 'maka.quick-library/links/google';
  const githubKey = 'maka.quick-library/links/github';
  const wikiKey = 'maka.quick-library/links/wiki';
  const qaKey = 'maka.quick-qa/tool/quick-question';

  // Custom order names only google and ask-maka; newly added github and wiki follow in default order.
  // Disabling qaKey must not filter out the bar fallback.
  const applied = applyFallbackPrefs(collected, {
    version: 1,
    order: [googleKey, askKey],
    disabled: [githubKey, qaKey],
  });

  assert.deepEqual(
    applied.row.map((entry) => entry.prefKey),
    [googleKey, askKey, wikiKey],
  );
  assert.deepEqual(
    applied.bar.map((entry) => entry.prefKey),
    [qaKey],
  );
  assert.equal(applied.modEnter?.prefKey, qaKey);

  // Disabling every row fallback leaves no fallback section and no active row selection, while keeping bar fallbacks.
  const allDisabled = applyFallbackPrefs(collected, {
    version: 1,
    order: [googleKey, askKey],
    disabled: [askKey, googleKey, githubKey, wikiKey],
  });
  assert.deepEqual(allDisabled.row, []);
  assert.deepEqual(
    allDisabled.bar.map((entry) => entry.prefKey),
    [qaKey],
  );
  const sections = buildSearchSections({
    results: [],
    fallbacks: allDisabled.row,
    fallbackTitle: 'Use "rust" with…',
  });
  assert.deepEqual(sections, []);
  assert.equal(selectedRowIndex([], null), -1);
});

test('moveFallbackItem, reorderVisibleFallbackKeys, toggleFallbackDisabled, and reset helpers enforce boundaries', () => {
  const initial = ['a', 'b', 'c'];

  // Boundary moves are no-ops and do not mutate input.
  assert.deepEqual(moveFallbackItem(initial, 'a', 'up'), ['a', 'b', 'c']);
  assert.deepEqual(moveFallbackItem(initial, 'c', 'down'), ['a', 'b', 'c']);
  assert.deepEqual(moveFallbackItem(initial, 'missing', 'up'), ['a', 'b', 'c']);

  assert.deepEqual(moveFallbackItem(initial, 'b', 'up'), ['b', 'a', 'c']);
  assert.deepEqual(moveFallbackItem(initial, 'b', 'down'), ['a', 'c', 'b']);
  assert.deepEqual(initial, ['a', 'b', 'c']);

  // Moving back to default order collapses stored order to empty when no hidden items remain.
  const movedOnce = reorderVisibleFallbackKeys([], ['a', 'b', 'c'], ['a', 'b', 'c'], 'b', 'up');
  assert.deepEqual(movedOnce, ['b', 'a', 'c']);
  assert.equal(
    hasCustomFallbackOrder({ version: 1, order: movedOnce, disabled: [] }, ['a', 'b', 'c']),
    true,
  );

  const movedBack = reorderVisibleFallbackKeys(movedOnce, movedOnce, ['a', 'b', 'c'], 'b', 'down');
  assert.deepEqual(movedBack, []);
  assert.equal(
    hasCustomFallbackOrder({ version: 1, order: movedBack, disabled: [] }, ['a', 'b', 'c']),
    false,
  );

  // Hidden offline plugin keys are preserved behind reordered visible items.
  const withHidden = reorderVisibleFallbackKeys(
    ['a', 'offline', 'b', 'c'],
    ['a', 'b', 'c'],
    ['a', 'b', 'c'],
    'c',
    'up',
  );
  assert.deepEqual(withHidden, ['a', 'c', 'b', 'offline']);

  // Toggle disabled and explicit enabled/disabled states.
  const afterDisable = toggleFallbackDisabled([], 'a');
  assert.deepEqual(afterDisable, ['a']);
  assert.deepEqual(toggleFallbackDisabled(afterDisable, 'a', false), ['a']);
  assert.deepEqual(toggleFallbackDisabled(afterDisable, 'a', true), []);
  assert.deepEqual(toggleFallbackDisabled(afterDisable, 'a'), []);

  // Resetting order preserves disabled toggles; resetFallbackPrefs clears everything.
  const customized = { version: 1, order: ['b', 'a'], disabled: ['c'] };
  assert.deepEqual(resetFallbackOrder(customized), { version: 1, order: [], disabled: ['c'] });
  assert.deepEqual(resetFallbackPrefs(), DEFAULT_FALLBACK_PREFS);

  // orderFallbackEntries preserves default order when prefs.order is empty.
  assert.deepEqual(orderFallbackEntries([{ prefKey: 'a' }, { prefKey: 'b' }], []), [
    { prefKey: 'a' },
    { prefKey: 'b' },
  ]);
});

test('reorderVisibleFallbackKeys steps past multiple ghost keys in a single move', () => {
  const nextOrder = reorderVisibleFallbackKeys(
    ['a', 'ghost1', 'ghost2', 'b', 'c'],
    ['a', 'b', 'c'],
    ['a', 'b', 'c'],
    'b',
    'up',
  );
  assert.deepEqual(nextOrder, ['b', 'a', 'c', 'ghost1', 'ghost2']);
  assert.deepEqual(
    orderFallbackEntries([{ prefKey: 'a' }, { prefKey: 'b' }, { prefKey: 'c' }], nextOrder).map(
      (entry) => entry.prefKey,
    ),
    ['b', 'a', 'c'],
  );
});

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('createFallbackPrefsController queues pre-hydration toggle and move onto disk prefs without clobbering', async () => {
  const readGate = deferred();
  const writes = [];
  const storage = {
    getItem: () => readGate.promise,
    setItem: async (_key, value) => {
      writes.push(value);
    },
  };

  const shared = createFallbackPrefsBridgeState();
  const settingsCtrl = createFallbackPrefsController(storage, shared);
  const launcherCtrl = createFallbackPrefsController(storage, shared);

  const launcherSnapshots = [];
  launcherCtrl.subscribe(() => {
    launcherSnapshots.push(launcherCtrl.state.prefs);
  });

  void settingsCtrl.hydrate();
  // User toggles 'y' and moves 'b' up before disk hydration resolves.
  // Disk already has order ['c', 'a', 'b'] and disabled ['x']; move must recompute visible order from disk prefs.
  settingsCtrl.toggle('y');
  settingsCtrl.move(['a', 'b', 'c'], 'b', 'up');

  assert.equal(writes.length, 0);
  assert.equal(settingsCtrl.state.hydrated, false);

  readGate.resolve(
    JSON.stringify({
      version: 1,
      order: ['c', 'a', 'b'],
      disabled: ['x'],
    }),
  );
  await settingsCtrl.whenIdle();

  assert.equal(settingsCtrl.state.hydrated, true);
  assert.deepEqual(settingsCtrl.state.prefs, {
    version: 1,
    order: ['c', 'b', 'a'],
    disabled: ['x', 'y'],
  });
  assert.equal(writes.length, 1);
  assert.deepEqual(JSON.parse(writes[0]), {
    version: 1,
    order: ['c', 'b', 'a'],
    disabled: ['x', 'y'],
  });
  assert.deepEqual(launcherSnapshots.at(-1), settingsCtrl.state.prefs);
});

test('createFallbackPrefsController keeps hydrated false on read failure, refuses blind overwrite, and retries cleanly', async () => {
  let failRead = true;
  let diskValue = JSON.stringify({ version: 1, order: ['b', 'a'], disabled: ['x'] });
  const writes = [];
  const storage = {
    getItem: async () => {
      if (failRead) throw new Error('disk offline');
      return diskValue;
    },
    setItem: async (_key, value) => {
      writes.push(value);
      diskValue = value;
    },
  };

  const ctrl = createFallbackPrefsController(storage);
  await ctrl.hydrate();
  assert.equal(ctrl.state.hydrated, false);
  assert.ok(ctrl.state.failure instanceof Error);

  // Non-reset mutation while read keeps failing must retry hydration and never overwrite disk with empty defaults.
  ctrl.toggle('y');
  await ctrl.whenIdle();
  assert.equal(ctrl.state.hydrated, false);
  assert.equal(writes.length, 0);
  assert.ok(ctrl.state.failure instanceof Error);

  // Once disk recovers, retrying merges the new mutation onto the real disk prefs.
  failRead = false;
  ctrl.toggle('y');
  await ctrl.whenIdle();
  assert.equal(ctrl.state.hydrated, true);
  assert.equal(ctrl.state.failure, null);
  assert.deepEqual(ctrl.state.prefs, {
    version: 1,
    order: ['b', 'a'],
    disabled: ['x', 'y'],
  });
  assert.equal(writes.length, 1);

  // Explicit resetAll is allowed even when read fails persistently.
  const brokenWrites = [];
  const brokenCtrl = createFallbackPrefsController({
    getItem: async () => {
      throw new Error('corrupt storage');
    },
    setItem: async (_key, value) => {
      brokenWrites.push(value);
    },
  });
  await brokenCtrl.hydrate();
  assert.equal(brokenCtrl.state.hydrated, false);
  brokenCtrl.resetAll();
  await brokenCtrl.whenIdle();
  assert.equal(brokenCtrl.state.hydrated, true);
  assert.equal(brokenCtrl.state.failure, null);
  assert.deepEqual(brokenCtrl.state.prefs, DEFAULT_FALLBACK_PREFS);
  assert.equal(brokenWrites.length, 1);
  assert.deepEqual(JSON.parse(brokenWrites[0]), DEFAULT_FALLBACK_PREFS);
});

test('createFallbackPrefsController serializes writes, skips no-op edits, and guards failure state with writeToken', async () => {
  const writeGates = [deferred(), deferred()];
  const writeStarted = [deferred(), deferred()];
  let activeWrites = 0;
  let maxConcurrentWrites = 0;
  const startedWrites = [];
  const settledWrites = [];

  const storage = {
    getItem: async () => null,
    setItem: async (_key, value) => {
      const idx = startedWrites.length;
      startedWrites.push(value);
      writeStarted[idx].resolve();
      activeWrites += 1;
      maxConcurrentWrites = Math.max(maxConcurrentWrites, activeWrites);
      try {
        await writeGates[idx].promise;
        settledWrites.push(value);
      } finally {
        activeWrites -= 1;
      }
    },
  };

  const ctrl = createFallbackPrefsController(storage);
  await ctrl.hydrate();

  let notifications = 0;
  const failuresSeen = [];
  ctrl.subscribe(() => {
    notifications += 1;
    failuresSeen.push(ctrl.state.failure);
  });

  // No-op operations must not emit or schedule writes.
  ctrl.resetOrder();
  ctrl.move(['a', 'b'], 'a', 'up');
  ctrl.setEnabled('a', true);
  assert.equal(notifications, 0);
  assert.equal(startedWrites.length, 0);

  // Two rapid writes: write #1 fails, write #2 succeeds.
  // Strict serialization ensures write #2 only starts after write #1 settles; writeToken prevents stale failure flicker.
  ctrl.toggle('a');
  ctrl.toggle('b');
  await writeStarted[0].promise;
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(startedWrites.length, 1);
  assert.equal(maxConcurrentWrites, 1);

  writeGates[0].reject(new Error('transient io error'));
  await writeStarted[1].promise;
  assert.equal(startedWrites.length, 2);
  assert.equal(maxConcurrentWrites, 1);

  writeGates[1].resolve();
  await ctrl.whenIdle();

  assert.equal(ctrl.state.failure, null);
  assert.ok(failuresSeen.every((entry) => entry === null));
  assert.equal(settledWrites.length, 1);
  assert.deepEqual(JSON.parse(settledWrites[0]), {
    version: 1,
    order: [],
    disabled: ['a', 'b'],
  });
});
