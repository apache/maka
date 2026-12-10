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
import { buildSearchSections, collectFallbacks, fallbackKey } from '../app/quick-fallbacks.ts';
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
