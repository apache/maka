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
  buildSearchSections,
  collectFallbacks,
  fallbackKey,
  formatFallbackQuery,
  normalizeFallbackDetail,
  packLauncherSections,
  resolveFallbackIcon,
} from '../app/quick-fallbacks.ts';
import { selectedRowIndex } from '../app/quick-results.ts';

test('collectFallbacks preserves registration order across multiple tools and separates bar/row/mod+enter', () => {
  const seenQueries = [];
  const collected = collectFallbacks(
    [
      {
        key: 'quick-chat-ui/tool',
        tool: { name: 'Quick Chat' },
        defaultIcon: 'maka',
        fallbacks: (q) => {
          seenQueries.push(['chat', q]);
          return [{ id: 'ask-maka', title: 'Ask Maka', placement: 'row', run() {} }];
        },
      },
      {
        key: 'web-search-ui/tool',
        tool: { name: 'Web Search' },
        defaultIcon: 'link',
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
        key: 'quick-qa-ui/tool',
        tool: { name: 'Quick Q&A' },
        defaultIcon: 'maka',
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
    '  rust ownership  ',
    false,
  );

  assert.deepEqual(seenQueries, [
    ['chat', 'rust ownership'],
    ['web', 'rust ownership'],
    ['qa', 'rust ownership'],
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
        key: 'tool-a',
        tool: 'A',
        defaultIcon: 'app',
        fallbacks: () => [
          { id: 'search', title: 'First A', placement: 'row', run() {} },
          { id: 'search', title: 'Duplicate A', placement: 'row', run() {} },
        ],
      },
      {
        key: 'tool-b',
        tool: 'B',
        defaultIcon: 'link',
        fallbacks: () => [{ id: 'search', title: 'First B', placement: 'row', run() {} }],
      },
    ],
    'hello',
    false,
  );

  assert.deepEqual(
    collected.row.map((entry) => [entry.key, entry.fallback.title]),
    [
      [fallbackKey('tool-a', 'search'), 'First A'],
      [fallbackKey('tool-b', 'search'), 'First B'],
    ],
  );
});

test('collectFallbacks returns empty and skips callbacks when query is blank or inside a sub-scope', () => {
  let calls = 0;
  const sources = [
    {
      key: 'tool-a',
      tool: 'A',
      defaultIcon: 'app',
      fallbacks: () => {
        calls += 1;
        return [{ id: 'x', title: 'X', placement: 'row', run() {} }];
      },
    },
  ];

  assert.deepEqual(collectFallbacks(sources, '', false), {
    all: [],
    bar: [],
    row: [],
    modEnter: undefined,
  });
  assert.deepEqual(collectFallbacks(sources, '   \t\n  ', false), {
    all: [],
    bar: [],
    row: [],
    modEnter: undefined,
  });
  assert.deepEqual(collectFallbacks(sources, 'hello', true), {
    all: [],
    bar: [],
    row: [],
    modEnter: undefined,
  });
  assert.equal(calls, 0);
});

test('resolveFallbackIcon, normalizeFallbackDetail, and formatFallbackQuery handle defaults and long/multiline input', () => {
  assert.equal(resolveFallbackIcon({ id: 'a', title: 'A', run() {} }, 'maka'), 'maka');
  assert.equal(
    resolveFallbackIcon({ id: 'a', title: 'A', icon: 'link', run() {} }, 'maka'),
    'link',
  );
  assert.equal(normalizeFallbackDetail(undefined), undefined);
  assert.equal(normalizeFallbackDetail('   \n\t  '), undefined);
  assert.equal(
    normalizeFallbackDetail('  https://example.com/search?q=a\n  b  '),
    'https://example.com/search?q=a b',
  );
  assert.equal(formatFallbackQuery('  hello\n\tworld  '), 'hello world');
});

test('buildSearchSections promotes fallback section to index 0 when regular search has no matches', () => {
  const fallbackRows = [
    { key: 'chat/fallback/ask-maka' },
    { key: 'web/fallback/google' },
    { key: 'web/fallback/docs' },
  ];
  const sections = buildSearchSections({
    results: [],
    fallbacks: fallbackRows,
    fallbackTitle: 'Use "obscure" with…',
  });

  assert.equal(sections.length, 1);
  assert.deepEqual(sections[0], {
    key: 'fallbacks',
    title: 'Use "obscure" with…',
    rows: fallbackRows,
    start: 0,
  });
  const rows = sections.flatMap((section) => section.rows);
  assert.equal(selectedRowIndex(rows, null), 0);
  assert.equal(rows[selectedRowIndex(rows, null)].key, 'chat/fallback/ask-maka');
});

test('buildSearchSections appends fallbacks after regular results and preserves key-pinned selection across result changes', () => {
  const results = [{ key: 'item/1' }, { key: 'item/2' }];
  const fallbacks = [{ key: 'chat/fallback/ask-maka' }, { key: 'web/fallback/google' }];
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

  // User arrows down to the second fallback row (index 3).
  const selection = { key: 'web/fallback/google', index: 3 };
  assert.equal(selectedRowIndex(rows, selection), 3);

  // If regular results later shrink to 1 item, selection stays pinned to the same fallback key.
  const shrunk = buildSearchSections({
    results: [{ key: 'item/1' }],
    fallbacks,
    fallbackTitle: 'Use "alpha" with…',
  }).flatMap((section) => section.rows);
  assert.equal(selectedRowIndex(shrunk, selection), 2);
});

test('buildSearchSections and packLauncherSections return empty when every group has zero rows', () => {
  assert.deepEqual(
    buildSearchSections({ results: [], fallbacks: [], fallbackTitle: 'Use "x" with…' }),
    [],
  );
  assert.deepEqual(
    packLauncherSections([
      { key: 'a', title: 'A', rows: [] },
      { key: 'b', title: 'B', rows: [] },
    ]),
    [],
  );
  assert.equal(selectedRowIndex([], null), -1);
});
