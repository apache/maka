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

import test from 'node:test';
import assert from 'node:assert/strict';

import {
  collectHydratedRowTailPages,
  hasCompleteBody,
  mergeHistoryPage,
  sameHistoryRow,
} from '../app/history.ts';
import { skillTokenVisibleText, splitSkillTokenSegments } from '../app/skillTokenText.ts';
import {
  BoundedPlainTextCache,
  RowFindSegmentCache,
  buildConversationFindIndex,
  buildUnifiedFindItems,
  currentForPart,
  findLiteralRanges,
  findLoadedTargetIndex,
  findQueryRanges,
  findTermRanges,
  highlightForPart,
  rangesForPart,
  resolveActiveFindIndex,
  resolveRemoteRevealOutcome,
  resolveStepAfterLoadMore,
  searchMatchBackground,
  shouldLoadMoreOnStep,
  splitHighlightRuns,
  splitSourceFragments,
  stepFindMatchIndex,
} from '../app/conversationFindCore.ts';
import { userMessagePreview } from '../../../../plugins/shared/userMessagePreview.ts';

test('findLiteralRanges finds case-insensitive non-overlapping UTF-16 ranges including CJK and emoji', () => {
  assert.deepEqual(findLiteralRanges('Hello hello HELLO', 'hello'), [
    { start: 0, end: 5 },
    { start: 6, end: 11 },
    { start: 12, end: 17 },
  ]);
  assert.deepEqual(findLiteralRanges('aaaa', 'aa'), [
    { start: 0, end: 2 },
    { start: 2, end: 4 },
  ]);
  assert.deepEqual(findLiteralRanges('hello', '   '), []);

  const mixed = '🚀 你好 Maka，你好！';
  const ranges = findLiteralRanges(mixed, '你好');
  assert.equal(ranges.length, 2);
  assert.equal(mixed.slice(ranges[0].start, ranges[0].end), '你好');
  assert.equal(mixed.slice(ranges[1].start, ranges[1].end), '你好');
});

test('findLiteralRanges preserves full original code points when case folding expands length', () => {
  const turkish = 'İSTANBUL cafe';
  const cafeRanges = findLiteralRanges(turkish, 'cafe');
  assert.equal(cafeRanges.length, 1);
  assert.equal(turkish.slice(cafeRanges[0].start, cafeRanges[0].end), 'cafe');

  // Matching the base "i" prefix of U+0130 ("i\u0307") must cover the full "İ" code point.
  const dottedRanges = findLiteralRanges('aİb', 'ai');
  assert.deepEqual(dottedRanges, [{ start: 0, end: 2 }]);
  assert.equal('aİb'.slice(dottedRanges[0].start, dottedRanges[0].end), 'aİ');

  const singleDotted = findLiteralRanges('İ', 'i');
  assert.deepEqual(singleDotted, [{ start: 0, end: 1 }]);
});

test('findTermRanges and findQueryRanges handle multi-term recall queries', () => {
  const text = 'Alpha talks to beta and alpha again.';
  assert.deepEqual(
    findTermRanges(text, ['alpha', 'beta']).map((r) => text.slice(r.start, r.end)),
    ['Alpha', 'beta', 'alpha'],
  );

  // Overlapping terms prefer earlier-starting, then longer match.
  const overlapText = 'foobar foo';
  assert.deepEqual(
    findTermRanges(overlapText, ['foo', 'foobar']).map((r) => overlapText.slice(r.start, r.end)),
    ['foobar', 'foo'],
  );

  // The first "00" loses to "10"; the next "00" is still available.
  for (const [text, query, expected] of [
    ['1000', '10 00', ['10', '00']],
    ['ABABAB', 'BAB ABA', ['ABA', 'BAB']],
    ['小哈哈哈', '小哈 哈哈', ['小哈', '哈哈']],
    ['İ1000', '10 00', ['10', '00']],
  ]) {
    const ranges = findQueryRanges(text, query, 'terms');
    assert.deepEqual(
      ranges.map(({ start, end }) => text.slice(start, end)),
      expected,
    );
  }

  // In terms mode, prefer literal phrase when present; fall back to individual terms otherwise.
  const phraseText = 'hello world and hello';
  assert.deepEqual(
    findQueryRanges(phraseText, 'hello world', 'terms', ['hello', 'world']).map((r) =>
      phraseText.slice(r.start, r.end),
    ),
    ['hello world'],
  );
  const splitText = 'hello there, world!';
  assert.deepEqual(
    findQueryRanges(splitText, 'hello world', 'terms', ['hello', 'world']).map((r) =>
      splitText.slice(r.start, r.end),
    ),
    ['hello', 'world'],
  );
});

test('splitHighlightRuns and splitSourceFragments preserve text and textSource offsets', () => {
  const text = 'Find foo and FOO here';
  const ranges = findLiteralRanges(text, 'foo');
  const runs = splitHighlightRuns(text, ranges, 1);
  assert.deepEqual(runs, [
    { text: 'Find ', kind: 'plain', offset: 0 },
    { text: 'foo', kind: 'match', offset: 5 },
    { text: ' and ', kind: 'plain', offset: 8 },
    { text: 'FOO', kind: 'current', offset: 13 },
    { text: ' here', kind: 'plain', offset: 16 },
  ]);

  const fragments = [
    { offset: 100, text: 'Find fo' },
    { offset: 107, text: 'o and FOO here' },
  ];
  const slices = splitSourceFragments(fragments, ranges, 1);
  assert.deepEqual(slices, [
    { offset: 100, text: 'Find ', kind: 'plain' },
    { offset: 105, text: 'fo', kind: 'match' },
    { offset: 107, text: 'o', kind: 'match' },
    { offset: 108, text: ' and ', kind: 'plain' },
    { offset: 113, text: 'FOO', kind: 'current' },
    { offset: 116, text: ' here', kind: 'plain' },
  ]);
});

test('buildConversationFindIndex separates stable ranges from active match stepping and merges remote hits', () => {
  const index = buildConversationFindIndex([
    {
      entryKey: 'row-1',
      rowId: 'row-1',
      segmentKey: 'markdown',
      ranges: [
        { start: 0, end: 4 },
        { start: 10, end: 14 },
      ],
    },
    {
      entryKey: 'group-1',
      ownerKey: 'inner-row-2',
      rowId: 'inner-row-2',
      segmentKey: 'plain',
      ranges: [{ start: 3, end: 7 }],
    },
  ]);

  // rangesForPart returns the exact cached array reference independent of active stepping.
  const rangesA = rangesForPart(index, 'row-1', 'markdown');
  const rangesB = rangesForPart(index, 'row-1', 'markdown');
  assert.equal(rangesA, rangesB);
  assert.equal(currentForPart(index.matches[1], 'row-1', 'markdown'), 1);
  assert.equal(currentForPart(index.matches[2], 'row-1', 'markdown'), null);

  const unified = buildUnifiedFindItems(index.matches, [
    { key: 'old-1', placement: 'before', target: { id: 'old-1' } },
    { key: 'new-1', placement: 'after', target: { id: 'new-1' } },
  ]);
  assert.equal(unified.length, 5);
  assert.equal(unified[0].kind, 'remote');
  assert.equal(unified[1].kind, 'loaded');
  assert.equal(unified[4].kind, 'remote');

  // Default initial resolution prefers the first loaded match when available.
  assert.equal(resolveActiveFindIndex({ items: unified, previous: null }), 1);
  // Stepping backward into a preferred loaded row selects its last match when requested.
  assert.equal(
    resolveActiveFindIndex({
      items: unified,
      previous: null,
      preferredRowId: 'row-1',
      preferLastInPreferred: true,
    }),
    2,
  );
  assert.equal(
    resolveActiveFindIndex({
      items: unified,
      previous: index.matches[1],
    }),
    2,
  );

  assert.equal(stepFindMatchIndex(0, 5, 1), 1);
  assert.equal(stepFindMatchIndex(4, 5, 1), 0);
  assert.equal(stepFindMatchIndex(0, 5, -1), 4);
  assert.equal(stepFindMatchIndex(-1, 0, 1), -1);

  assert.deepEqual(highlightForPart(index, index.matches[2], 'inner-row-2', 'plain'), {
    ranges: [{ start: 3, end: 7 }],
    current: 0,
  });
  assert.equal(highlightForPart(index, index.matches[2], 'missing', 'plain'), null);

  assert.notEqual(searchMatchBackground(false, false), searchMatchBackground(false, true));
  assert.notEqual(searchMatchBackground(true, false), searchMatchBackground(true, true));
});

test('BoundedPlainTextCache skips uncacheable streaming prefixes and evicts LRU entries', () => {
  const cache = new BoundedPlainTextCache(2);
  let calls = 0;
  const compute = (label) => () => {
    calls += 1;
    return label;
  };

  assert.equal(cache.getOrCompute('stream', false, compute('v1')), 'v1');
  assert.equal(cache.getOrCompute('stream', false, compute('v2')), 'v2');
  assert.equal(calls, 2);

  assert.equal(cache.getOrCompute('a', true, compute('A')), 'A');
  assert.equal(cache.getOrCompute('b', true, compute('B')), 'B');
  // Touch 'a' so 'b' becomes least-recently used.
  assert.equal(cache.getOrCompute('a', true, compute('A-again')), 'A');
  assert.equal(calls, 4);

  // Inserting 'c' evicts 'b', keeping 'a'.
  assert.equal(cache.getOrCompute('c', true, compute('C')), 'C');
  assert.equal(cache.getOrCompute('a', true, compute('A-miss')), 'A');
  assert.equal(calls, 5);
  assert.equal(cache.getOrCompute('b', true, compute('B-recomputed')), 'B-recomputed');
  assert.equal(calls, 6);
});

test('matching directly against userMessagePreview aligns highlights after link stripping and CRLF', () => {
  const raw =
    'See [documentation](https://example.com/very/long/path) for needle details.\r\n' +
    'line 2\r\nline 3\r\nline 4\r\nline 5\r\nline 6';
  const preview = userMessagePreview(raw);
  assert.ok(preview);
  const ranges = findQueryRanges(preview, 'needle');
  assert.equal(ranges.length, 1);
  assert.equal(preview.slice(ranges[0].start, ranges[0].end), 'needle');
});

test('findLiteralRanges preserves contextual lowercasing alongside length-expanding characters', () => {
  assert.deepEqual(findLiteralRanges('ΟΣ', 'ος'), [{ start: 0, end: 2 }]);

  const withDottedI = 'İ ΟΣ';
  const sigmaRanges = findLiteralRanges(withDottedI, 'ος');
  assert.deepEqual(sigmaRanges, [{ start: 2, end: 4 }]);
  assert.equal(withDottedI.slice(sigmaRanges[0].start, sigmaRanges[0].end), 'ΟΣ');

  const upperQueryRanges = findLiteralRanges(withDottedI, 'ΟΣ');
  assert.deepEqual(upperQueryRanges, [{ start: 2, end: 4 }]);

  const dottedIRanges = findLiteralRanges(withDottedI, 'İ');
  assert.deepEqual(dottedIRanges, [{ start: 0, end: 1 }]);
  assert.equal(withDottedI.slice(dottedIRanges[0].start, dottedIRanges[0].end), 'İ');

  const withAstral = 'İa😀ΟΣ';
  const astralSigma = findLiteralRanges(withAstral, 'ος');
  assert.equal(astralSigma.length, 1);
  assert.equal(withAstral.slice(astralSigma[0].start, astralSigma[0].end), 'ΟΣ');
});

test('shouldLoadMoreOnStep and resolveStepAfterLoadMore advance into newly paged remote matches', () => {
  assert.equal(shouldLoadMoreOnStep(0, 25, -1, true), true);
  assert.equal(shouldLoadMoreOnStep(24, 25, 1, true), true);
  assert.equal(shouldLoadMoreOnStep(0, 25, 1, true), false);
  assert.equal(shouldLoadMoreOnStep(24, 25, -1, true), false);
  assert.equal(shouldLoadMoreOnStep(24, 25, 1, false), false);
  assert.equal(shouldLoadMoreOnStep(-1, 0, 1, true), true);
  assert.equal(shouldLoadMoreOnStep(-1, 25, 1, true), false);

  const loadedIndex = buildConversationFindIndex([
    { entryKey: 'm-56', segmentKey: 'markdown', ranges: [{ start: 0, end: 6 }] },
    { entryKey: 'm-57', segmentKey: 'markdown', ranges: [{ start: 0, end: 6 }] },
  ]);

  // Room pagination prepends older unloaded hits before loaded matches.
  const afterRoomLoad = buildUnifiedFindItems(loadedIndex.matches, [
    { key: 'm-10', placement: 'before', target: 'm-10' },
    { key: 'm-20', placement: 'before', target: 'm-20' },
  ]);
  // Pressing Next at the end loads older hits and lands on the earliest newly added hit.
  assert.equal(
    resolveStepAfterLoadMore({
      items: afterRoomLoad,
      previousRemoteKeys: new Set(),
      fallbackIndex: 3,
      delta: 1,
    }),
    0,
  );
  // Pressing Previous at index 0 loads older hits and lands on the newest newly added hit.
  assert.equal(
    resolveStepAfterLoadMore({
      items: afterRoomLoad,
      previousRemoteKeys: new Set(),
      fallbackIndex: 2,
      delta: -1,
    }),
    1,
  );

  // Conversation pagination appends newer unloaded hits after previously fetched hits.
  const afterConvLoad = buildUnifiedFindItems(loadedIndex.matches, [
    { key: 'c-1', placement: 'after', target: 'c-1' },
    { key: 'c-2', placement: 'after', target: 'c-2' },
    { key: 'c-3', placement: 'after', target: 'c-3' },
  ]);
  assert.equal(
    resolveStepAfterLoadMore({
      items: afterConvLoad,
      previousRemoteKeys: new Set(['c-1']),
      fallbackIndex: 2,
      delta: 1,
    }),
    3,
  );

  // When no new remote hits were discovered, stepping wraps normally.
  assert.equal(
    resolveStepAfterLoadMore({
      items: afterRoomLoad,
      previousRemoteKeys: new Set(['m-10', 'm-20']),
      fallbackIndex: 3,
      delta: 1,
    }),
    0,
  );
});

test('RowFindSegmentCache caches unchanged rows and throttles streaming updates', () => {
  const cache = new RowFindSegmentCache();
  cache.prepareQuery('literal\0needle\0');
  let calls = 0;
  const deferred = [];
  const seg1 = [{ entryKey: 'r1', segmentKey: 'md', ranges: [{ start: 0, end: 6 }] }];
  const seg2 = [
    {
      entryKey: 'r1',
      segmentKey: 'md',
      ranges: [
        { start: 0, end: 6 },
        { start: 10, end: 16 },
      ],
    },
  ];

  // Initial compute runs immediately.
  const first = cache.getOrCompute(
    'r1',
    'needle',
    { streaming: true, now: 1000, throttleMs: 150, onThrottleDeferred: (ms) => deferred.push(ms) },
    () => {
      calls += 1;
      return seg1;
    },
  );
  assert.equal(first, seg1);
  assert.equal(calls, 1);

  // Unchanged signature returns cached segments without recomputing.
  const same = cache.getOrCompute(
    'r1',
    'needle',
    { streaming: false, now: 1020, throttleMs: 150 },
    () => {
      calls += 1;
      return seg2;
    },
  );
  assert.equal(same, seg1);
  assert.equal(calls, 1);

  // Streaming delta within throttle window reuses cached segments and schedules trailing delay.
  const throttled = cache.getOrCompute(
    'r1',
    'needle and needle',
    { streaming: true, now: 1050, throttleMs: 150, onThrottleDeferred: (ms) => deferred.push(ms) },
    () => {
      calls += 1;
      return seg2;
    },
  );
  assert.equal(throttled, seg1);
  assert.equal(calls, 1);
  assert.deepEqual(deferred, [100]);

  // Once streaming ends (or throttle window elapses), recompute happens immediately.
  const final = cache.getOrCompute(
    'r1',
    'needle and needle',
    { streaming: false, now: 1060, throttleMs: 150 },
    () => {
      calls += 1;
      return seg2;
    },
  );
  assert.equal(final, seg2);
  assert.equal(calls, 2);

  // Query change invalidates cached entries.
  cache.prepareQuery('literal\0other\0');
  cache.getOrCompute(
    'r1',
    'needle and needle',
    { streaming: false, now: 1070, throttleMs: 150 },
    () => {
      calls += 1;
      return [];
    },
  );
  assert.equal(calls, 3);
});

test('splitSkillTokenSegments preserves /skill and session reference pills with exact offsets', () => {
  const text = '/skill:review check [@Design Doc](maka://session/sess_42) for needle';
  const segments = splitSkillTokenSegments({ text, offset: 0 });
  assert.deepEqual(
    segments.map((s) => ({ kind: s.kind, text: s.text, start: s.start, end: s.end })),
    [
      { kind: 'skill', text: '/skill:review', start: 0, end: 13 },
      { kind: 'text', text: ' check ', start: 13, end: 20 },
      { kind: 'session', text: '[@Design Doc](maka://session/sess_42)', start: 20, end: 57 },
      { kind: 'text', text: ' for needle', start: 57, end: text.length },
    ],
  );
  assert.equal(segments[2].kind === 'session' ? segments[2].label : '', '@Design Doc');
  assert.equal(segments[2].kind === 'session' ? segments[2].sessionId : '', 'sess_42');
});

test('splitSourceFragments accumulates UTF-8 byte offsets across CJK and emoji', () => {
  const fragments = [{ offset: 100, text: '中🦀needle文' }];
  const ranges = findLiteralRanges(fragments[0].text, 'needle');
  assert.deepEqual(ranges, [{ start: 3, end: 9 }]);
  assert.deepEqual(splitSourceFragments(fragments, ranges, 0), [
    { offset: 100, text: '中🦀', kind: 'plain' },
    { offset: 107, text: 'needle', kind: 'current' },
    { offset: 113, text: '文', kind: 'plain' },
  ]);
});

test('findLiteralRanges aligns Unicode simple case folding (final sigma, long s, Kelvin)', () => {
  assert.deepEqual(findLiteralRanges('ΟΣ', 'σ'), [{ start: 1, end: 2 }]);
  assert.deepEqual(findLiteralRanges('ος', 'Σ'), [{ start: 1, end: 2 }]);
  assert.deepEqual(findLiteralRanges('ſimple', 'S'), [{ start: 0, end: 1 }]);
  assert.deepEqual(findLiteralRanges('Kelvin', 'k'), [{ start: 0, end: 1 }]);
});

test('Greek symbol hits survive loading history in both directions', () => {
  for (const [symbol, letter] of ['ϐβ', 'ϑθ', 'ϕφ', 'ϖπ', 'ϰκ', 'ϱρ', 'ϵε']) {
    for (const query of [symbol, letter, letter.toUpperCase()]) {
      const text = `İ🧪 ${symbol} ${letter} x`;
      const expected = [
        { start: 4, end: 5 },
        { start: 6, end: 7 },
      ];
      assert.deepEqual(findQueryRanges(text, query), expected);
      assert.deepEqual(findTermRanges(text, [query, 'none']), expected);
    }
  }
});

test('micro sign and Greek mu keep the same source ranges when history loads', () => {
  for (const query of ['µs', 'μs', 'Μs']) {
    const text = '🧪 µs μs Μs ms';
    const ranges = findQueryRanges(text, query);
    assert.deepEqual(ranges, [
      { start: 3, end: 5 },
      { start: 6, end: 8 },
      { start: 9, end: 11 },
    ]);
    assert.deepEqual(findQueryRanges('İ' + text, query), [
      { start: 4, end: 6 },
      { start: 7, end: 9 },
      { start: 10, end: 12 },
    ]);
  }
});

test('resolveActiveFindIndex leaves remote-only results unrevealed so first Next visits index 0', () => {
  const items = buildUnifiedFindItems(
    [],
    [
      { key: 'r1', placement: 'before', target: 't1' },
      { key: 'r2', placement: 'before', target: 't2' },
    ],
  );
  const initial = resolveActiveFindIndex({ items, previous: null });
  assert.equal(initial, -1);
  assert.equal(stepFindMatchIndex(initial, items.length, 1), 0);
  assert.equal(stepFindMatchIndex(initial, items.length, -1), 1);
});

test('RowFindSegmentCache tracks text separately without concatenating into signature', () => {
  const cache = new RowFindSegmentCache();
  cache.prepareQuery('literal\0needle\0');
  let calls = 0;
  const s1 = [{ entryKey: 'r1', segmentKey: 'md', ranges: [{ start: 0, end: 6 }] }];
  const s2 = [
    {
      entryKey: 'r1',
      segmentKey: 'md',
      ranges: [
        { start: 0, end: 6 },
        { start: 7, end: 13 },
      ],
    },
  ];
  assert.equal(
    cache.getOrCompute(
      'r1',
      'assistant\0body',
      { text: 'needle', streaming: false, now: 100, throttleMs: 0 },
      () => (++calls, s1),
    ),
    s1,
  );
  assert.equal(
    cache.getOrCompute(
      'r1',
      'assistant\0body',
      { text: 'needle', streaming: false, now: 101, throttleMs: 0 },
      () => (++calls, s2),
    ),
    s1,
  );
  assert.equal(calls, 1);
  assert.equal(
    cache.getOrCompute(
      'r1',
      'assistant\0body',
      { text: 'needle needle', streaming: false, now: 102, throttleMs: 0 },
      () => (++calls, s2),
    ),
    s2,
  );
  assert.equal(calls, 2);
});

test('skillTokenVisibleText aligns matching to visible chip labels and excludes hidden URIs', () => {
  const group = {
    text: '/skill:review check [@Design Doc](maka://session/sess_42) for needle',
    offset: 0,
  };
  const visible = skillTokenVisibleText([group]);
  assert.equal(visible, '/skill:review check @Design Doc for needle');
  assert.deepEqual(findLiteralRanges(visible, 'sess_42'), []);
  assert.deepEqual(findLiteralRanges(visible, 'maka://'), []);
  assert.deepEqual(findLiteralRanges(visible, 'Design'), [{ start: 21, end: 27 }]);
  const segments = splitSkillTokenSegments(group);
  assert.equal(segments[2].visibleStart, 20);
  assert.equal(segments[2].visibleEnd, 31);
  assert.equal(segments[3].visibleStart, 31);
  assert.equal(segments[3].visibleEnd, visible.length);
});

test('findLoadedTargetIndex resolves only the revealed target and rejects unrelated fallbacks', () => {
  const index = buildConversationFindIndex([
    {
      entryKey: 'process/turn_1',
      ownerKey: 'row_other',
      rowId: 'row_other',
      segmentKey: 'markdown',
      ranges: [{ start: 0, end: 6 }],
    },
    {
      entryKey: 'row_target',
      ownerKey: 'row_target',
      rowId: 'row_target',
      segmentKey: 'plain',
      ranges: [
        { start: 0, end: 6 },
        { start: 12, end: 18 },
      ],
    },
  ]);
  const items = buildUnifiedFindItems(index.matches, [
    { key: 'remote:1', placement: 'before', target: 'r1' },
  ]);

  assert.equal(
    findLoadedTargetIndex({ items, preferredRowId: 'row_target', preferredEntryKey: 'row_target' }),
    2,
  );
  assert.equal(
    findLoadedTargetIndex({
      items,
      preferredRowId: 'row_target',
      preferredEntryKey: 'row_target',
      preferLastInPreferred: true,
    }),
    3,
  );
  // Missing rowId must return -1 even when preferredEntryKey matches a sibling row in the same group.
  assert.equal(
    findLoadedTargetIndex({
      items,
      preferredRowId: 'row_missing',
      preferredEntryKey: 'process/turn_1',
    }),
    -1,
  );
  // Entry-only targets (such as Room or Baka outbox entries) resolve by entryKey and reject misses.
  assert.equal(findLoadedTargetIndex({ items, preferredEntryKey: 'row_target' }), 2);
  assert.equal(findLoadedTargetIndex({ items, preferredEntryKey: 'baka/missing' }), -1);
});

test('resolveRemoteRevealOutcome keeps unavailable/partial loads retryable and rejects only confirmed misses', () => {
  const index = buildConversationFindIndex([
    {
      entryKey: 'row_target',
      ownerKey: 'row_target',
      rowId: 'row_target',
      segmentKey: 'plain',
      ranges: [
        { start: 0, end: 6 },
        { start: 12, end: 18 },
      ],
    },
  ]);
  const remoteOnly = buildUnifiedFindItems(
    [],
    [{ key: 'remote:1', placement: 'before', target: 'r1' }],
  );
  const loadedItems = buildUnifiedFindItems(index.matches, []);

  // Transient history load failure (e.g. resetHistory returning false) must stay retryable.
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'unavailable' },
      items: remoteOnly,
    }),
    { kind: 'retryable' },
  );

  // Confirmed non-visible row (e.g. hidden in Chat/Baka or deleted in Room) is rejected.
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'not_visible' },
      items: remoteOnly,
    }),
    { kind: 'reject' },
  );

  // Complete reveal with no visible local match on that row is a confirmed text mismatch -> reject.
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'revealed', entryKey: 'row_other', rowId: 'row_other' },
      items: loadedItems,
    }),
    { kind: 'reject' },
  );

  // Partial (unhydrated large row) reveal without local match stays retryable rather than rejected.
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'revealed', entryKey: 'row_other', rowId: 'row_other', partial: true },
      items: loadedItems,
    }),
    { kind: 'retryable' },
  );

  // Complete reveal matching the revealed row locates the exact match (respecting direction).
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'revealed', entryKey: 'row_target', rowId: 'row_target' },
      items: loadedItems,
      preferLastInPreferred: false,
    }),
    { kind: 'located', index: 0 },
  );
  assert.deepEqual(
    resolveRemoteRevealOutcome({
      result: { kind: 'revealed', entryKey: 'row_target', rowId: 'row_target' },
      items: loadedItems,
      preferLastInPreferred: true,
    }),
    { kind: 'located', index: 1 },
  );
});

test('mergeHistoryPage batches many chunks for one row into a single merged Row with preserved metadata', () => {
  const position = { kind: 'live', sequence: 42, itemIndex: 0 };
  const order = { section: 0, sequence: 42, itemIndex: 0 };
  const pageCount = 40;
  const chunkSize = 32 * 1024;
  const totalBytes = pageCount * chunkSize;
  const makeChunk = (i) => {
    const label = `chunk_${String(i).padStart(2, '0')}_`;
    const body = label + 'a'.repeat(chunkSize - label.length);
    return {
      messageId: 'm_large',
      turnId: 't_large',
      timestamp: 1_700_000_000_000,
      position,
      order,
      field: 'body',
      role: 'assistant',
      offset: i * chunkSize,
      text: body,
      totalBytes,
      ...(i === 0 ? { attachments: [{ id: 'att_1', name: 'spec.md' }], hasReferences: true } : {}),
    };
  };

  const prefixChunk = makeChunk(0);
  const [baseline] = mergeHistoryPage([prefixChunk], () => undefined, false, 100);
  assert.equal(hasCompleteBody(baseline), false);
  assert.equal(baseline.attachments?.length, 1);

  const tailChunks = [];
  for (let i = 1; i < pageCount; i += 1) tailChunks.push(makeChunk(i));

  const mergedRows = mergeHistoryPage(
    tailChunks,
    (key) => (key === baseline.key ? baseline : undefined),
    false,
    100,
  );
  assert.equal(mergedRows.length, 1);
  const merged = mergedRows[0];
  assert.equal(hasCompleteBody(merged), true);
  assert.equal(merged.fragments.length, pageCount);
  assert.equal(merged.text.length, totalBytes);
  assert.equal(merged.attachments?.length, 1);
  assert.equal(merged.hasReferences, true);
  assert.ok(merged.text.startsWith('chunk_00_'));
  assert.ok(merged.text.includes('chunk_39_'));

  // Re-merging identical prefix/tail chunks produces no redundant change entry.
  assert.deepEqual(
    mergeHistoryPage([prefixChunk], (key) => (key === merged.key ? merged : undefined), false, 100),
    [],
  );
});

test('collectHydratedRowTailPages accumulates multi-page tail chunks for a single publish and respects cap/cancel', async () => {
  const targetPos = { kind: 'live', sequence: 99, itemIndex: 0 };
  const nextPos = { kind: 'live', sequence: 100, itemIndex: 0 };
  const chunkSize = 32 * 1024;
  const pageCount = 36;
  const totalBytes = pageCount * chunkSize;

  const fetchCalls = [];
  const hydrated = await collectHydratedRowTailPages({
    initialCursor: { position: targetPos, field: 'body', offset: chunkSize },
    initialThrough: 100,
    targetPosition: targetPos,
    targetField: 'body',
    maxBytes: 16 * 1024 * 1024,
    isCurrent: () => true,
    sameRow: sameHistoryRow,
    fetchPage: async (cursor) => {
      fetchCalls.push(cursor.offset);
      const nextOffset = cursor.offset + chunkSize;
      const doneWithTarget = nextOffset >= totalBytes;
      return {
        chunks: [
          {
            messageId: 'm_99',
            turnId: 't_99',
            timestamp: 1_700_000_000_000,
            position: targetPos,
            order: { section: 0, sequence: 99, itemIndex: 0 },
            field: 'body',
            role: 'assistant',
            offset: cursor.offset,
            text: 'x'.repeat(chunkSize),
            totalBytes,
          },
        ],
        after: doneWithTarget
          ? { position: nextPos, field: 'body', offset: 0 }
          : { ...cursor, offset: nextOffset },
        through: 101,
      };
    },
  });

  assert.equal(hydrated.kind, 'ok');
  assert.equal(hydrated.pagesFetched, pageCount - 1);
  assert.equal(fetchCalls.length, pageCount - 1);
  assert.equal(hydrated.chunks.length, pageCount - 1);
  assert.deepEqual(hydrated.after, { position: nextPos, field: 'body', offset: 0 });
  assert.equal(hydrated.through, 101);

  // Mid-hydration cancellation aborts cleanly without returning partial publish payload.
  let alive = true;
  let cancelFetches = 0;
  const cancelled = await collectHydratedRowTailPages({
    initialCursor: { position: targetPos, field: 'body', offset: chunkSize },
    initialThrough: 100,
    targetPosition: targetPos,
    targetField: 'body',
    maxBytes: 16 * 1024 * 1024,
    isCurrent: () => alive,
    sameRow: sameHistoryRow,
    fetchPage: async (cursor) => {
      cancelFetches += 1;
      if (cancelFetches === 2) alive = false;
      return {
        chunks: [],
        after: { ...cursor, offset: cursor.offset + chunkSize },
        through: 100,
      };
    },
  });
  assert.deepEqual(cancelled, { kind: 'cancelled' });
  assert.equal(cancelFetches, 2);

  // maxBytes stops hydration monotonically without infinite looping.
  let capFetches = 0;
  const capped = await collectHydratedRowTailPages({
    initialCursor: { position: targetPos, field: 'body', offset: chunkSize },
    initialThrough: 100,
    targetPosition: targetPos,
    targetField: 'body',
    maxBytes: chunkSize * 3,
    isCurrent: () => true,
    sameRow: sameHistoryRow,
    fetchPage: async (cursor) => {
      capFetches += 1;
      return {
        chunks: [],
        after: { ...cursor, offset: cursor.offset + chunkSize },
        through: 100,
      };
    },
  });
  assert.equal(capped.kind, 'ok');
  assert.equal(capFetches, 2);
});

test('expanded lowercase text keeps a later matching term when the first term misses', () => {
  const text = 'İ😀 ΟΣ';
  assert.deepEqual(findQueryRanges(text, 'absent missing', 'terms'), []);
  assert.deepEqual(findQueryRanges(text, 'absent ος', 'terms'), [{ start: 4, end: 6 }]);
});
