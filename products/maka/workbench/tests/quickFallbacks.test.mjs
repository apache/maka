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
  sameFallbackPrefs,
  serializeFallbackPrefs,
  setFallbackEnabled,
} from '../app/quick-fallbacks.ts';
import { selectedRowIndex, selectionAfterAction } from '../app/quick-results.ts';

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
            {
              id: 'quick-question',
              title: 'Quick question',
              shortcut: 'mod+enter',
              run() {},
            },
            {
              id: 'secondary-bar',
              title: 'Secondary',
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

test('parseFallbackPrefs rejects damaged or unknown-version payloads so stored prefs are never overwritten silently', () => {
  assert.equal(FALLBACK_PREFS_STORAGE_KEY, 'maka.quick-launcher.fallbacks');
  assert.deepEqual(parseFallbackPrefs(null), DEFAULT_FALLBACK_PREFS);

  for (const damaged of [
    '',
    '   ',
    '{not valid json',
    '[]',
    '"hello"',
    'null',
    JSON.stringify({ version: 2, order: ['a'], disabled: ['b'] }),
    JSON.stringify({ order: ['a'] }),
    JSON.stringify({ version: 1, order: 'bad', disabled: [] }),
    JSON.stringify({ version: 1, order: [], disabled: 123 }),
    JSON.stringify({ version: 1, order: ['a', 42], disabled: [] }),
    JSON.stringify({ version: 1, order: [], disabled: [true] }),
  ]) {
    assert.throws(() => parseFallbackPrefs(damaged));
  }

  const serialized = serializeFallbackPrefs({
    version: 1,
    order: ['k1', 'k1', '  k2  ', ''],
    disabled: ['k3', 'k3', ''],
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

test('moveFallbackItem, reorderVisibleFallbackKeys, setFallbackEnabled, and resetFallbackOrder enforce boundaries and ghost-key skipping', () => {
  const initial = ['a', 'b', 'c'];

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

  // A single move steps cleanly past multiple ghost keys while preserving them for later re-enable.
  const pastGhosts = reorderVisibleFallbackKeys(
    ['a', 'ghost1', 'ghost2', 'b', 'c'],
    ['a', 'b', 'c'],
    ['a', 'b', 'c'],
    'b',
    'up',
  );
  assert.deepEqual(pastGhosts, ['b', 'a', 'c', 'ghost1', 'ghost2']);
  assert.deepEqual(
    orderFallbackEntries([{ prefKey: 'a' }, { prefKey: 'b' }, { prefKey: 'c' }], pastGhosts).map(
      (entry) => entry.prefKey,
    ),
    ['b', 'a', 'c'],
  );

  // Absolute enable/disable is idempotent so replaying against hydrated disk state cannot flip user intent.
  const afterDisable = setFallbackEnabled([], 'a', false);
  assert.deepEqual(afterDisable, ['a']);
  assert.deepEqual(setFallbackEnabled(afterDisable, 'a', false), ['a']);
  assert.deepEqual(setFallbackEnabled(afterDisable, 'a', true), []);
  assert.deepEqual(setFallbackEnabled([], 'a', true), []);

  // Resetting order preserves disabled toggles.
  const customized = { version: 1, order: ['b', 'a'], disabled: ['c'] };
  const reset = resetFallbackOrder(customized);
  assert.deepEqual(reset, { version: 1, order: [], disabled: ['c'] });
  assert.equal(sameFallbackPrefs(customized, reset), false);
  assert.equal(sameFallbackPrefs(reset, { version: 1, order: [], disabled: ['c'] }), true);
});

test('buildSearchSections groups titled sections inside tool scope and keeps flat results otherwise', () => {
  const rows = [
    { key: 'p1', section: 'Pinned' },
    { key: 'p2', section: 'Pinned' },
    { key: 'r1', section: 'Recent' },
  ];

  // Inside tool scope: partitions into Pinned and Recent with accurate start offsets.
  const grouped = buildSearchSections({
    results: rows,
    fallbacks: [],
    fallbackTitle: 'Unused',
    grouped: true,
  });
  assert.deepEqual(
    grouped.map((s) => ({
      key: s.key,
      title: s.title,
      start: s.start,
      keys: s.rows.map((r) => r.key),
    })),
    [
      { key: 'section:Pinned', title: 'Pinned', start: 0, keys: ['p1', 'p2'] },
      { key: 'section:Recent', title: 'Recent', start: 2, keys: ['r1'] },
    ],
  );

  // Without sections on any row: stays a single untitled section.
  const plain = buildSearchSections({
    results: [{ key: 'r1' }, { key: 'r2' }],
    fallbacks: [],
    fallbackTitle: 'Unused',
    grouped: true,
  });
  assert.deepEqual(
    plain.map((s) => ({ key: s.key, title: s.title, start: s.start })),
    [{ key: 'results', title: null, start: 0 }],
  );

  // On global search (grouped omitted/false): keeps results flat even if rows carry section metadata.
  const ungrouped = buildSearchSections({
    results: rows,
    fallbacks: [],
    fallbackTitle: 'Unused',
  });
  assert.deepEqual(
    ungrouped.map((s) => ({ key: s.key, title: s.title, start: s.start })),
    [{ key: 'results', title: null, start: 0 }],
  );
});

test('selectionAfterAction clamps focus on single-item deletion and preserves tracking on pin/unpin', () => {
  // Deleting middle row focuses the next item at the same index.
  const afterMiddle = selectionAfterAction([{ key: 'a' }, { key: 'c' }], 'b', 1);
  assert.deepEqual(afterMiddle, { key: 'c', index: 1 });
  assert.equal(selectedRowIndex([{ key: 'a' }, { key: 'c' }], afterMiddle), 1);

  // Deleting last row clamps to the new final row.
  const afterLast = selectionAfterAction([{ key: 'a' }, { key: 'b' }], 'c', 2);
  assert.deepEqual(afterLast, { key: 'b', index: 1 });
  assert.equal(selectedRowIndex([{ key: 'a' }, { key: 'b' }], afterLast), 1);

  // Deleting the sole remaining row clears selection to null (-1 index).
  const afterEmpty = selectionAfterAction([], 'a', 0);
  assert.equal(afterEmpty, null);
  assert.equal(selectedRowIndex([], afterEmpty), -1);

  // Pinning or unpinning moves the acted-on row: selection follows its new index consistently even from initial row 0.
  const afterPin = selectionAfterAction([{ key: 'c' }, { key: 'a' }, { key: 'b' }], 'c', 2);
  assert.deepEqual(afterPin, { key: 'c', index: 0 });
  assert.equal(selectedRowIndex([{ key: 'c' }, { key: 'a' }, { key: 'b' }], afterPin), 0);

  const afterUnpinTop = selectionAfterAction([{ key: 'b' }, { key: 'c' }, { key: 'a' }], 'a', 0);
  assert.deepEqual(afterUnpinTop, { key: 'a', index: 2 });
  assert.equal(selectedRowIndex([{ key: 'b' }, { key: 'c' }, { key: 'a' }], afterUnpinTop), 2);

  // When an action leaves the row at the exact same index, selection state stays untouched.
  assert.equal(selectionAfterAction([{ key: 'a' }, { key: 'b' }], 'a', 0), undefined);
});
