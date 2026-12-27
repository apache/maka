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
  aggregateQuietRunStats,
  formatQuietRunLiveMeta,
  formatQuietRunSummary,
  formatQuietTurnLabel,
  groupBakaChatTurns,
  quietGroupKey,
} from '../app/bakaQuietRuns.ts';
import { formatDuration } from '../app/duration.ts';
import {
  buildTurnNavigationItems,
  resolveLoadedNavigationAnchorKey,
} from '../app/turnNavigationCore.ts';

function quietSlice(turnKey, overrides = {}) {
  return {
    turnKey,
    leadingVisible: [],
    hasSummary: true,
    foldable: true,
    running: false,
    bodyEntries: [{ kind: 'work', item: { kind: 'process', key: `proc/${turnKey}`, turnKey } }],
    trailingVisible: [],
    hasBakaReply: false,
    ...overrides,
  };
}

const enLabels = {
  backgroundWork: 'Background work',
  updatesCount: (n) => (n === 1 ? '1 update' : `${n} updates`),
  toolsCount: (n) => (n === 1 ? '1 tool' : `${n} tools`),
  messagesCount: (n) => (n === 1 ? '1 agent message' : `${n} agent messages`),
  thoughtsCount: (n) => (n === 1 ? '1 thought' : `${n} thoughts`),
  formatDuration,
};

const zhLabels = {
  backgroundWork: '后台处理',
  updatesCount: (n) => `${n} 次唤醒`,
  toolsCount: (n) => `${n} 个工具`,
  messagesCount: (n) => `${n} 条 Agent 消息`,
  thoughtsCount: (n) => `${n} 条思考`,
  formatDuration,
};

test('collapses 17 contiguous quiet background turns into a single quietSummary row', () => {
  const turns = Array.from({ length: 17 }, (_, i) => quietSlice(`t-${i + 1}`));
  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.equal(out.length, 1);
  assert.equal(out[0].kind, 'quietSummary');
  assert.equal(out[0].key, 'quiet/t-1');
  assert.equal(out[0].turnKeys.length, 17);
  assert.equal(out[0].followedByBakaTurnId, undefined);
});

test('single-turn summary and multi-turn quietSummary use distinct keys for clean remounts', () => {
  const oneTurn = [quietSlice('t-1')];

  // Single completed turn emits summary with turn/t-1.
  const single = groupBakaChatTurns({
    turns: oneTurn,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(single.length, 1);
  assert.equal(single[0].kind, 'summary');
  assert.equal(single[0].key, 'turn/t-1');

  // Trailing wake-up upgrades to quietSummary with distinct key quiet/t-1.
  const promoted = groupBakaChatTurns({
    turns: oneTurn,
    trailingWorkingPlaceholder: true,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(promoted.length, 1);
  assert.equal(promoted[0].kind, 'quietSummary');
  assert.equal(promoted[0].key, 'quiet/t-1');
  assert.notEqual(promoted[0].key, single[0].key);

  // Subsequent wake-ups keep the same quiet/t-1 key in place.
  const grown = groupBakaChatTurns({
    turns: [...oneTurn, quietSlice('t-2', { running: true })],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(grown.length, 1);
  assert.equal(grown[0].kind, 'quietSummary');
  assert.equal(grown[0].key, 'quiet/t-1');
  assert.deepEqual(grown[0].turnKeys, ['t-1', 't-2']);

  // Reverting from placeholder back to a single settled turn switches key back to turn/t-1.
  const reverted = groupBakaChatTurns({
    turns: oneTurn,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(reverted.length, 1);
  assert.equal(reverted[0].kind, 'summary');
  assert.equal(reverted[0].key, 'turn/t-1');
});

test('merges preceding quiet turns into the single work row above a following SendUser reply', () => {
  const turns = [
    ...Array.from({ length: 17 }, (_, i) => quietSlice(`t-${i + 1}`)),
    quietSlice('t-18', {
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/t-18', turnId: 't-18' }],
    }),
  ];
  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.deepEqual(
    out.map((item) => item.kind),
    ['quietSummary', 'visible'],
  );
  assert.equal(out[0].key, 'quiet/t-1');
  assert.equal(out[0].turnKeys.length, 18);
  assert.equal(out[0].turnKeys[17], 't-18');
  assert.equal(out[0].followedByBakaTurnId, 't-18');
  assert.equal(out[1].item.key, 'baka/t-18');
});

test('alternating visible messages and quiet runs never emit more than one work row between visible entries', () => {
  const turns = [
    quietSlice('h-1', {
      leadingVisible: [{ kind: 'row', key: 'row/h-1' }],
    }),
    quietSlice('q-1'),
    quietSlice('q-2', {
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/q-2', turnId: 'q-2' }],
    }),
    quietSlice('q-3'),
    quietSlice('q-4'),
    quietSlice('h-2', {
      leadingVisible: [{ kind: 'row', key: 'row/h-2' }],
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/h-2', turnId: 'h-2' }],
    }),
  ];

  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.deepEqual(
    out.map((item) =>
      item.kind === 'visible'
        ? `visible:${item.item.key}`
        : item.kind === 'quietSummary'
          ? `quiet:${item.turnKeys.join(',')}`
          : `${item.kind}:${item.turnKey ?? item.key}`,
    ),
    [
      'visible:row/h-1',
      'quiet:h-1,q-1,q-2',
      'visible:baka/q-2',
      'quiet:q-3,q-4',
      'visible:row/h-2',
      'summary:h-2',
      'visible:baka/h-2',
    ],
  );
});

test('in-progress trailing quiet wake-up reuses the same summary key in place without spawning bakaWorking', () => {
  const baseTurns = [quietSlice('t-1'), quietSlice('t-2')];

  // Hidden wake-up user row creates an empty silent slice for t-3 before its first process arrives.
  const emptyTrailingWake = quietSlice('t-3', {
    hasSummary: false,
    running: true,
    bodyEntries: [],
  });
  const beforeProjection = groupBakaChatTurns({
    turns: [...baseTurns, emptyTrailingWake],
    trailingWorkingPlaceholder: true,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(beforeProjection.length, 1);
  assert.equal(beforeProjection[0].kind, 'quietSummary');
  assert.equal(beforeProjection[0].key, 'quiet/t-1');
  assert.deepEqual(beforeProjection[0].turnKeys, ['t-1', 't-2']);
  assert.equal(beforeProjection[0].activePlaceholder, true);

  // Once t-3 projects as running, key stays quiet/t-1 and turnKeys grows in place.
  const afterProjection = groupBakaChatTurns({
    turns: [...baseTurns, quietSlice('t-3', { running: true })],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.equal(afterProjection.length, 1);
  assert.equal(afterProjection[0].kind, 'quietSummary');
  assert.equal(afterProjection[0].key, 'quiet/t-1');
  assert.deepEqual(afterProjection[0].turnKeys, ['t-1', 't-2', 't-3']);
  assert.equal(afterProjection[0].activePlaceholder, undefined);

  // When no preceding quiet work exists (directly after a visible reply), bakaWorking still appears.
  const freshRun = groupBakaChatTurns({
    turns: [
      quietSlice('t-done', {
        hasBakaReply: true,
        trailingVisible: [{ kind: 'baka', key: 'baka/t-done', turnId: 't-done' }],
      }),
    ],
    trailingWorkingPlaceholder: true,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.deepEqual(
    freshRun.map((item) => item.kind),
    ['summary', 'visible', 'bakaWorking'],
  );
});

test('empty silent slices in the middle of a quiet run do not split the group', () => {
  const turns = [
    quietSlice('t-1'),
    quietSlice('t-2'),
    quietSlice('t-empty', { hasSummary: false, bodyEntries: [] }),
    quietSlice('t-3'),
    quietSlice('t-4', {
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/t-4', turnId: 't-4' }],
    }),
  ];

  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.deepEqual(
    out.map((item) => item.kind),
    ['quietSummary', 'visible'],
  );
  assert.equal(out[0].key, 'quiet/t-1');
  assert.deepEqual(out[0].turnKeys, ['t-1', 't-2', 't-3', 't-4']);
  assert.equal(out[0].followedByBakaTurnId, 't-4');
});

test('mid-turn user steering preserves exact work-A -> steer -> work-B order without reordering', () => {
  const turns = [
    quietSlice('q-1'),
    quietSlice('q-2'),
    quietSlice('t-steer', {
      leadingVisible: [{ kind: 'row', key: 'row/initial-prompt' }],
      foldable: false,
      bodyEntries: [
        { kind: 'work', item: { kind: 'process', key: 'proc/work-a', turnKey: 't-steer' } },
        { kind: 'visible', item: { kind: 'row', key: 'row/mid-turn-steer' } },
        { kind: 'work', item: { kind: 'process', key: 'proc/work-b', turnKey: 't-steer' } },
      ],
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/t-steer', turnId: 't-steer' }],
    }),
  ];

  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.deepEqual(
    out.map((item) =>
      item.kind === 'visible'
        ? `visible:${item.item.key}`
        : item.kind === 'work'
          ? `work:${item.item.key}`
          : item.kind === 'quietSummary'
            ? `quiet:${item.turnKeys.join(',')}`
            : `${item.kind}:${item.turnKey}`,
    ),
    [
      'quiet:q-1,q-2',
      'visible:row/initial-prompt',
      'summary:t-steer',
      'work:proc/work-a',
      'visible:row/mid-turn-steer',
      'work:proc/work-b',
      'visible:baka/t-steer',
    ],
  );
});

test('progressive disclosure expands quietTurn rows first and only expands clicked sub-turn work', () => {
  const turns = [
    quietSlice('t-1'),
    quietSlice('t-2'),
    quietSlice('t-3', {
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/t-3', turnId: 't-3' }],
    }),
  ];
  const groupKey = quietGroupKey('t-1');

  // Level 1: expand group -> compact per-turn rows, none of the heavy work panels loaded yet.
  const level1 = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: (key) => key === groupKey,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.deepEqual(
    level1.map((item) =>
      item.kind === 'quietTurn'
        ? `turn:${item.turnKey}:${item.index}/${item.total}:replied=${item.replied}`
        : item.kind,
    ),
    [
      'quietSummary',
      'turn:t-1:0/3:replied=false',
      'turn:t-2:1/3:replied=false',
      'turn:t-3:2/3:replied=true',
      'visible',
    ],
  );

  // Level 2: expand only t-2 -> nested work entries appear right under t-2.
  const level2 = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: (key) => key === groupKey,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: (key) => key === 't-2',
  });
  assert.deepEqual(
    level2.map((item) =>
      item.kind === 'work'
        ? `work:${item.item.key}:nested=${item.nested}`
        : item.kind === 'quietTurn'
          ? `turn:${item.turnKey}`
          : item.kind,
    ),
    ['quietSummary', 'turn:t-1', 'turn:t-2', 'work:proc/t-2:nested=true', 'turn:t-3', 'visible'],
  );
});

test('unrecovered failed turn breaks quiet grouping so its failure remains visible', () => {
  const turns = [
    quietSlice('t-1'),
    quietSlice('t-2'),
    quietSlice('t-fail', {
      foldable: false,
      bodyEntries: [
        { kind: 'work', item: { kind: 'process', key: 'proc/t-fail', turnKey: 't-fail' } },
        { kind: 'visible', item: { kind: 'row', key: 'failure/t-fail' } },
      ],
    }),
    quietSlice('t-3'),
    quietSlice('t-4'),
  ];

  const out = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  assert.deepEqual(
    out.map((item) =>
      item.kind === 'visible'
        ? `visible:${item.item.key}`
        : item.kind === 'quietSummary'
          ? `quiet:${item.turnKeys.join(',')}`
          : item.kind === 'work'
            ? `work:${item.item.key}`
            : `${item.kind}:${item.turnKey}`,
    ),
    [
      'quiet:t-1,t-2',
      'summary:t-fail',
      'work:proc/t-fail',
      'visible:failure/t-fail',
      'quiet:t-3,t-4',
    ],
  );
});

test('quiet run summary aggregates active work duration and omits context token watermarks', () => {
  const metrics = Array.from({ length: 17 }, (_, i) => ({
    turnKey: `t-${i + 1}`,
    elapsedMs: i === 0 ? 12_000 : 18_750, // sum = 12s + 16*18.75s = 312s = 5m 12s
    counts: { thoughts: 1, tools: i < 16 ? 5 : 4, messages: 0 }, // sum = 84 tools
    running: false,
    outcome: 'completed',
  }));
  const stats = aggregateQuietRunStats({ turns: metrics });

  assert.equal(stats.updates, 17);
  assert.equal(stats.tools, 84);
  assert.equal(stats.totalMs, 312_000);
  assert.equal(stats.running, false);

  const en = formatQuietRunSummary(stats, enLabels);
  const zh = formatQuietRunSummary(stats, zhLabels);
  assert.equal(en, 'Background work · 17 updates · 84 tools · 5m 12s');
  assert.equal(zh, '后台处理 · 17 次唤醒 · 84 个工具 · 5m 12s');
  assert.doesNotMatch(en, /token/i);
  assert.doesNotMatch(zh, /token/i);

  // Active placeholder increments live update count without duplicating rows.
  const liveStats = aggregateQuietRunStats({ turns: metrics, activePlaceholder: true });
  assert.equal(liveStats.updates, 18);
  assert.equal(liveStats.running, true);
  assert.equal(formatQuietRunLiveMeta(liveStats, enLabels), '18 updates · 84 tools · 5m 12s');

  // Sub-turn label hides token usage while collapsed and restores it when expanded.
  const rowLabels = {
    ...enLabels,
    stepIndex: (index) => `Update #${index}`,
    replied: 'Replied',
    working: 'Working…',
  };
  const collapsedTurn = formatQuietTurnLabel(
    {
      index: 16,
      replied: true,
      running: false,
      elapsedMs: 18_000,
      counts: { thoughts: 1, tools: 4, messages: 0 },
      expanded: false,
      usageSummary: '368,420 tokens',
    },
    rowLabels,
  );
  assert.equal(collapsedTurn, 'Update #17 · Replied · 4 tools · 18s');
  assert.doesNotMatch(collapsedTurn, /token/i);

  const expandedTurn = formatQuietTurnLabel(
    {
      index: 16,
      replied: true,
      running: false,
      elapsedMs: 18_000,
      counts: { thoughts: 1, tools: 4, messages: 0 },
      expanded: true,
      usageSummary: '368,420 tokens',
    },
    rowLabels,
  );
  assert.equal(expandedTurn, 'Update #17 · Replied · 4 tools · 18s · 368,420 tokens');
});

test('TurnNavigation anchor resolution stays aligned with baka replies after quiet turns collapse', () => {
  const turns = [
    quietSlice('q-1'),
    quietSlice('q-2'),
    quietSlice('t-reply', {
      hasBakaReply: true,
      trailingVisible: [{ kind: 'baka', key: 'baka/t-reply', turnId: 't-reply' }],
    }),
  ];
  const grouped = groupBakaChatTurns({
    turns,
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });

  const displayByKey = new Map();
  for (const item of grouped) {
    if (item.kind === 'visible') displayByKey.set(item.item.key, item.item);
    else displayByKey.set(item.key, item);
  }

  const pos = { kind: 'live', sequence: 30, fact: 'f-30', itemIndex: 0 };
  const navItems = buildTurnNavigationItems({
    landmarks: {
      through: 30,
      items: [
        {
          turnId: 't-reply',
          importedTurn: null,
          order: { path: [30], itemIndex: 0 },
          position: pos,
          lastPosition: pos,
          label: 'Background wake-up',
          origin: { kind: 'baka_worker', sessionId: 'w-1' },
        },
      ],
    },
    userRows: [],
    reading: 'chat',
    bakaView: 'baka',
    bakaMessagesForTurn: (turnKey) =>
      turnKey === 't-reply'
        ? [
            {
              sequence: 5,
              messageId: 'm-5',
              index: 0,
              text: 'Final synthesized report',
              at: 1_700_000_000_000,
              turnId: 't-reply',
            },
          ]
        : [],
  });

  assert.equal(navItems.length, 1);
  assert.equal(navItems[0].turnKey, 't-reply');
  const anchorKey = resolveLoadedNavigationAnchorKey({
    item: navItems[0],
    reading: 'chat',
    bakaView: 'baka',
    resolveTrajectoryKey: () => null,
    lookupDisplayEntry: (key) => displayByKey.get(key),
    lookupUserRowKey: () => null,
  });
  assert.equal(anchorKey, 'baka/t-reply');
  assert.equal(grouped[0].kind, 'quietSummary');
  assert.equal(grouped[0].key, 'quiet/q-1');
  assert.equal(grouped[0].followedByBakaTurnId, 't-reply');
});

function spliceDiff(prevKeys, nextKeys) {
  let start = 0;
  let end = nextKeys.length;
  let oldEnd = prevKeys.length;
  while (start < end && start < oldEnd && nextKeys[start] === prevKeys[start]) start++;
  while (end > start && oldEnd > start && nextKeys[end - 1] === prevKeys[oldEnd - 1]) {
    end--;
    oldEnd--;
  }
  return [start, oldEnd - start, end - start];
}

function displayKeysOf(items) {
  return items.map((item) =>
    item.kind === 'visible' || item.kind === 'work' ? item.item.key : item.key,
  );
}

function quietKeysOf(items) {
  return items.filter((item) => item.kind === 'quietSummary').map((item) => item.key);
}

test('quietSummary keeps a stable key across 64-turn 8-by-8 prepends and live appends without spliceFrom replacement', () => {
  const allQuiet = Array.from({ length: 64 }, (_, index) =>
    quietSlice(
      `t-${index + 1}`,
      index === 63
        ? {
            hasBakaReply: true,
            trailingVisible: [{ kind: 'baka', key: 'baka/t-64', turnId: 't-64' }],
          }
        : {},
    ),
  );

  // Cold-start tail page: last 8 turns (t-57..t-64).
  let prev = groupBakaChatTurns({
    turns: allQuiet.slice(56),
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  const stableKey = prev[0].key;
  assert.equal(stableKey, 'quiet/t-57');

  // Prepend 8 older turns per page until all 64 turns are loaded.
  for (let start = 48; start >= 0; start -= 8) {
    const next = groupBakaChatTurns({
      turns: allQuiet.slice(start),
      trailingWorkingPlaceholder: false,
      isGroupExpanded: () => false,
      isSingleTurnExpanded: () => false,
      isSubTurnExpanded: () => false,
      previousQuietGroupKeys: quietKeysOf(prev),
    });
    assert.equal(next[0].kind, 'quietSummary');
    assert.equal(next[0].key, stableKey);
    assert.equal(next[0].turnKeys.length, 64 - start);
    assert.deepEqual(spliceDiff(displayKeysOf(prev), displayKeysOf(next)), [2, 0, 0]);
    prev = next;
  }

  // Prepending an older visible user row before the 64-turn quiet run is a pure insert with zero deletes.
  const withOlderVisible = groupBakaChatTurns({
    turns: [
      quietSlice('t-0', {
        leadingVisible: [{ kind: 'row', key: 'row/u-0' }],
        hasSummary: false,
        foldable: false,
        bodyEntries: [],
      }),
      ...allQuiet,
    ],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: quietKeysOf(prev),
  });
  assert.equal(withOlderVisible[1].kind, 'quietSummary');
  assert.equal(withOlderVisible[1].key, stableKey);
  assert.deepEqual(spliceDiff(displayKeysOf(prev), displayKeysOf(withOlderVisible)), [0, 0, 1]);

  // Live tail append on an open quiet run (no trailing baka reply yet) also preserves key stability in both directions.
  const openQuiet = Array.from({ length: 64 }, (_, index) => quietSlice(`q-${index + 1}`));
  let openPrev = groupBakaChatTurns({
    turns: openQuiet.slice(56),
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  const openKey = openPrev[0].key;
  assert.equal(openKey, 'quiet/q-57');

  for (let start = 48; start >= 0; start -= 8) {
    const next = groupBakaChatTurns({
      turns: openQuiet.slice(start),
      trailingWorkingPlaceholder: false,
      isGroupExpanded: () => false,
      isSingleTurnExpanded: () => false,
      isSubTurnExpanded: () => false,
      previousQuietGroupKeys: quietKeysOf(openPrev),
    });
    assert.equal(next[0].key, openKey);
    assert.deepEqual(spliceDiff(displayKeysOf(openPrev), displayKeysOf(next)), [1, 0, 0]);
    openPrev = next;
  }

  // Append live quiet turns and an active trailing placeholder after the full 64-turn prepend.
  const liveSlices = [...openQuiet];
  for (let n = 65; n <= 68; n++) {
    liveSlices.push(quietSlice(`q-${n}`));
    const next = groupBakaChatTurns({
      turns: liveSlices,
      trailingWorkingPlaceholder: n === 68,
      isGroupExpanded: () => false,
      isSingleTurnExpanded: () => false,
      isSubTurnExpanded: () => false,
      previousQuietGroupKeys: quietKeysOf(openPrev),
    });
    assert.equal(next[0].key, openKey);
    assert.equal(next[0].turnKeys.length, n);
    assert.deepEqual(spliceDiff(displayKeysOf(openPrev), displayKeysOf(next)), [1, 0, 0]);
    openPrev = next;
  }

  // Expanding the group survives an older prepend: the summary stays mounted and only new sub-turns insert.
  const expandedBefore = groupBakaChatTurns({
    turns: openQuiet.slice(56),
    trailingWorkingPlaceholder: false,
    isGroupExpanded: (key) => key === openKey,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: [openKey],
  });
  const expandedAfter = groupBakaChatTurns({
    turns: openQuiet.slice(48),
    trailingWorkingPlaceholder: false,
    isGroupExpanded: (key) => key === openKey,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: quietKeysOf(expandedBefore),
  });
  assert.equal(expandedAfter[0].key, openKey);
  assert.deepEqual(
    spliceDiff(displayKeysOf(expandedBefore), displayKeysOf(expandedAfter)),
    [1, 0, 8],
  );
});

test('quietSummary handles merges, splits, and single-turn transitions deterministically without key collisions', () => {
  // Two separate quiet groups plus a third unmerged group.
  const beforeMerge = groupBakaChatTurns({
    turns: [
      quietSlice('t-1'),
      quietSlice('t-2', {
        trailingVisible: [{ kind: 'bakaNote', key: 'baka/t-2/note', turnId: 't-2' }],
      }),
      quietSlice('t-4'),
      quietSlice('t-5', {
        hasBakaReply: true,
        trailingVisible: [{ kind: 'baka', key: 'baka/t-5', turnId: 't-5' }],
      }),
      quietSlice('t-7'),
      quietSlice('t-8'),
    ],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  assert.deepEqual(quietKeysOf(beforeMerge), ['quiet/t-1', 'quiet/t-4', 'quiet/t-7']);

  // When the first two groups merge via t-3, the merged group deterministically picks the tail-closer
  // anchor (quiet/t-4) while the unmerged group keeps quiet/t-7 with no key collision.
  const afterMerge = groupBakaChatTurns({
    turns: [
      quietSlice('t-1'),
      quietSlice('t-2'),
      quietSlice('t-3'),
      quietSlice('t-4'),
      quietSlice('t-5', {
        hasBakaReply: true,
        trailingVisible: [{ kind: 'baka', key: 'baka/t-5', turnId: 't-5' }],
      }),
      quietSlice('t-7'),
      quietSlice('t-8'),
    ],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: quietKeysOf(beforeMerge),
  });
  assert.deepEqual(quietKeysOf(afterMerge), ['quiet/t-4', 'quiet/t-7']);

  // Splitting a merged group (anchor quiet/t-4) when t-2 gains a reply gives the older half a fresh
  // key (quiet/t-1) and preserves quiet/t-4 on the newer half without collision.
  const afterSplit = groupBakaChatTurns({
    turns: [
      quietSlice('t-1'),
      quietSlice('t-2', {
        hasBakaReply: true,
        trailingVisible: [{ kind: 'baka', key: 'baka/t-2', turnId: 't-2' }],
      }),
      quietSlice('t-3'),
      quietSlice('t-4'),
      quietSlice('t-5', {
        hasBakaReply: true,
        trailingVisible: [{ kind: 'baka', key: 'baka/t-5', turnId: 't-5' }],
      }),
      quietSlice('t-7'),
      quietSlice('t-8'),
    ],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: quietKeysOf(afterMerge),
  });
  const splitKeys = quietKeysOf(afterSplit);
  assert.deepEqual(splitKeys, ['quiet/t-1', 'quiet/t-4', 'quiet/t-7']);
  assert.equal(new Set(splitKeys).size, splitKeys.length);

  // Demoting a group back to a single turn still switches from quiet/... to turn/... for clean remounts.
  const demoted = groupBakaChatTurns({
    turns: [quietSlice('t-4')],
    trailingWorkingPlaceholder: false,
    isGroupExpanded: () => false,
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
    previousQuietGroupKeys: ['quiet/t-4'],
  });
  assert.equal(demoted.length, 1);
  assert.equal(demoted[0].kind, 'summary');
  assert.equal(demoted[0].key, 'turn/t-4');
});

test('switching to Trajectory and back to Chat preserves prepended quiet/q-9 key and expanded state', () => {
  const allQuiet = Array.from({ length: 16 }, (_, index) => quietSlice(`q-${index + 1}`));
  const expandedGroups = new Set();
  let lastBakaChat = undefined;

  const projectBakaChat = (turns) => {
    const previousQuietGroupKeys = lastBakaChat ? quietKeysOf(lastBakaChat) : undefined;
    lastBakaChat = groupBakaChatTurns({
      turns,
      trailingWorkingPlaceholder: false,
      isGroupExpanded: (key) => expandedGroups.has(key),
      isSingleTurnExpanded: () => false,
      isSubTurnExpanded: () => false,
      previousQuietGroupKeys,
    });
    return lastBakaChat;
  };

  // Load tail q-9..q-16, prepend q-1..q-8, and expand the stable quiet/q-9 group.
  const initial = projectBakaChat(allQuiet.slice(8));
  assert.equal(initial[0].kind, 'quietSummary');
  assert.equal(initial[0].key, 'quiet/q-9');

  const prepended = projectBakaChat(allQuiet);
  assert.equal(prepended[0].kind, 'quietSummary');
  assert.equal(prepended[0].key, 'quiet/q-9');

  expandedGroups.add('quiet/q-9');
  const expandedInChat = projectBakaChat(allQuiet);
  assert.equal(expandedInChat[0].key, 'quiet/q-9');
  assert.equal(expandedInChat.filter((item) => item.kind === 'quietTurn').length, 16);

  // Switch to Trajectory (separate display branch; Baka Chat memo retains its previous output
  // and quietGroupStates is not pruned against Trajectory entries).
  let mode = 'trajectory';
  const displayed = () =>
    mode === 'trajectory'
      ? allQuiet.map((slice) => ({
          kind: 'trajectory-turn',
          key: `trajectory-turn/${slice.turnKey}`,
        }))
      : projectBakaChat(allQuiet);

  assert.equal(displayed()[0].kind, 'trajectory-turn');
  assert.equal(expandedGroups.has('quiet/q-9'), true);

  // Switch back to Chat and re-project: key must remain quiet/q-9 (not reset to quiet/q-1)
  // and all 16 expanded sub-turns must remain open.
  mode = 'chat';
  const backInChat = displayed();
  assert.equal(backInChat[0].kind, 'quietSummary');
  assert.equal(backInChat[0].key, 'quiet/q-9');
  assert.equal(backInChat.filter((item) => item.kind === 'quietTurn').length, 16);
  assert.equal(expandedGroups.has('quiet/q-9'), true);
});
