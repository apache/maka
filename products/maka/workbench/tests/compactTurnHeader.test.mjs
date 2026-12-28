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
import { groupBakaChatTurns, quietGroupKey } from '../app/bakaQuietRuns.ts';
import { describeBakaReplyMessages } from '../app/bakaTranscriptCore.ts';
import {
  firstVisibleBakaGroupHeader,
  isTurnSummaryMergeable,
  resolveBakaHeaderLayout,
  resolveInlineSummaryEmphasis,
  resolveMergedScrollTargetKey,
  resolveMergedSummaryHeaders,
} from '../app/compactTurnHeaderCore.ts';

function bakaMessage(sequence, overrides = {}) {
  return {
    sequence,
    messageId: `m-${sequence}`,
    index: 0,
    at: Date.UTC(2026, 11, 28, 10, 52 + sequence),
    turnId: 't1',
    text: `Reply ${sequence}`,
    ...overrides,
  };
}

const isVisibleMessage = (message) =>
  Boolean(message.text?.trim()) ||
  Boolean(message.attachments?.length) ||
  Boolean(message.discovery) ||
  Boolean(message.choices);

test('merges single-turn summary with following Baka reply across collapsed and expanded states including folded work rows', () => {
  const collapsed = [
    { kind: 'row', key: 'row/u1', rowId: 'u1' },
    { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
    { kind: 'baka', key: 'baka/t1', turnId: 't1' },
  ];
  const expandedWithProcessAndFoldedRows = [
    { kind: 'row', key: 'row/u1', rowId: 'u1' },
    { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
    { kind: 'process', key: 'proc/t1/1', group: { turnKey: 't1' }, nested: false },
    { kind: 'row', key: 'row/t1/failure', turnKey: 't1', work: true },
    { kind: 'row', key: 'row/t1/intermediate', turnKey: 't1', work: true },
    { kind: 'process', key: 'proc/t1/2', group: { turnKey: 't1' }, nested: false },
    { kind: 'baka', key: 'baka/t1', turnId: 't1' },
  ];

  const options = {
    enabled: true,
    hasVisibleBakaReply: () => true,
    isSummaryMergeable: () => true,
  };

  for (const entries of [collapsed, expandedWithProcessAndFoldedRows]) {
    const merged = resolveMergedSummaryHeaders(entries, options);
    assert.equal(merged.summaryToBakaTurnId.get('turn/t1'), 't1');
    assert.equal(merged.bakaTurnIdToSummaryKey.get('t1'), 'turn/t1');
  }
});

test('keeps multi-turn quietSummary standalone so earlier silent wakes never inherit the final reply header', () => {
  const groupKey = quietGroupKey('t1');
  const slices = [
    {
      turnKey: 't1',
      leadingVisible: [],
      hasSummary: true,
      foldable: true,
      running: false,
      bodyEntries: [
        { kind: 'work', item: { kind: 'process', key: 'proc/t1', group: { turnKey: 't1' } } },
      ],
      trailingVisible: [],
      hasBakaReply: false,
    },
    {
      turnKey: 't2',
      leadingVisible: [],
      hasSummary: true,
      foldable: true,
      running: false,
      bodyEntries: [
        { kind: 'work', item: { kind: 'process', key: 'proc/t2', group: { turnKey: 't2' } } },
      ],
      trailingVisible: [{ kind: 'baka', key: 'baka/t2', turnId: 't2' }],
      hasBakaReply: true,
    },
  ];

  const buildEntries = (groupOpen, subTurnOpen) =>
    groupBakaChatTurns({
      turns: slices,
      trailingWorkingPlaceholder: false,
      isGroupExpanded: () => groupOpen,
      isSingleTurnExpanded: () => false,
      isSubTurnExpanded: () => subTurnOpen,
    }).map((item) => {
      if (item.kind === 'visible') return item.item;
      if (item.kind === 'work') return item.nested ? { ...item.item, nested: true } : item.item;
      return item;
    });

  for (const [groupOpen, subTurnOpen] of [
    [false, false],
    [true, false],
    [true, true],
  ]) {
    const entries = buildEntries(groupOpen, subTurnOpen);
    const merged = resolveMergedSummaryHeaders(entries, {
      enabled: true,
      hasVisibleBakaReply: (turnId) => turnId === 't2',
      isSummaryMergeable: () => true,
    });
    assert.equal(merged.summaryToBakaTurnId.has(groupKey), false);
    assert.equal(merged.bakaTurnIdToSummaryKey.has('t2'), false);
  }
});

test('unifies failed and aborted turn merge eligibility across live and persisted folded turns', () => {
  assert.equal(isTurnSummaryMergeable({ foldable: true, outcome: 'completed' }), true);
  assert.equal(isTurnSummaryMergeable({ foldable: true, outcome: null }), true);
  assert.equal(isTurnSummaryMergeable({ foldable: false, outcome: 'completed' }), false);
  assert.equal(isTurnSummaryMergeable({ foldable: true, outcome: 'failed' }), false);
  assert.equal(isTurnSummaryMergeable({ foldable: true, outcome: 'aborted' }), false);
});

test('keeps pure-process turns, invisible Baka replies, and unmergeable boundaries standalone', () => {
  const entries = [
    { kind: 'summary', key: 'turn/pure', turnKey: 'pure' },
    { kind: 'summary', key: 'turn/unanswered', turnKey: 'unanswered' },
    { kind: 'bakaNote', key: 'baka/unanswered/note', turnId: 'unanswered' },
    { kind: 'summary', key: 'turn/empty', turnKey: 'empty' },
    { kind: 'baka', key: 'baka/empty', turnId: 'empty' },
    { kind: 'summary', key: 'turn/nonfold', turnKey: 'nonfold' },
    { kind: 'baka', key: 'baka/nonfold', turnId: 'nonfold' },
    { kind: 'summary', key: 'turn/mismatch', turnKey: 'mismatch' },
    { kind: 'baka', key: 'baka/other', turnId: 'other' },
    { kind: 'summary', key: 'turn/midrow', turnKey: 'midrow' },
    { kind: 'row', key: 'row/mid', turnKey: 'midrow' },
    { kind: 'baka', key: 'baka/midrow', turnId: 'midrow' },
    { kind: 'summary', key: 'turn/divider', turnKey: 'divider' },
    { kind: 'baka', key: 'baka/divider', turnId: 'divider' },
  ];

  const merged = resolveMergedSummaryHeaders(entries, {
    enabled: true,
    hasVisibleBakaReply: (turnId) => turnId !== 'empty',
    isSummaryMergeable: (turnKey) => turnKey !== 'nonfold',
    hasBoundaryBeforeEntry: (entryKey) => entryKey === 'baka/divider',
  });
  assert.equal(merged.summaryToBakaTurnId.size, 0);
  assert.equal(merged.bakaTurnIdToSummaryKey.size, 0);

  const disabled = resolveMergedSummaryHeaders(
    [
      { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
      { kind: 'baka', key: 'baka/t1', turnId: 't1' },
    ],
    {
      enabled: false,
      hasVisibleBakaReply: () => true,
      isSummaryMergeable: () => true,
    },
  );
  assert.equal(disabled.summaryToBakaTurnId.size, 0);
});

test('resolves merged anchor scroll targets to the hoisted header while collapsed and keeps body target when expanded', () => {
  const merged = resolveMergedSummaryHeaders(
    [
      { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
      { kind: 'baka', key: 'baka/t1', turnId: 't1' },
    ],
    {
      enabled: true,
      hasVisibleBakaReply: () => true,
      isSummaryMergeable: () => true,
    },
  );

  assert.equal(
    resolveMergedScrollTargetKey('baka/t1', merged, () => false),
    'turn/t1',
  );
  assert.equal(
    resolveMergedScrollTargetKey('baka/t1', merged, () => true),
    'baka/t1',
  );
  assert.equal(
    resolveMergedScrollTargetKey('baka/other', merged, () => false),
    'baka/other',
  );
  assert.equal(
    resolveMergedScrollTargetKey('row/u1', merged, () => false),
    'row/u1',
  );
});

test('multi-message single turn merges only the first visible group header and preserves subsequent group headers', () => {
  const messages = [
    bakaMessage(1, { text: '' }),
    bakaMessage(2, { text: 'First visible reply', workerSessionId: 'worker-a', at: 1_000 }),
    bakaMessage(3, { text: 'Follow-up in same group', workerSessionId: 'worker-a', at: 2_000 }),
    bakaMessage(4, { text: 'Second worker report', workerSessionId: 'worker-b', at: 3_000 }),
  ];

  const firstHeader = firstVisibleBakaGroupHeader(messages, isVisibleMessage);
  assert.deepEqual(firstHeader, {
    groupIndex: 1,
    firstVisibleSequence: 2,
    workerSessionId: 'worker-a',
    groupHasDiscovery: false,
    firstVisibleAt: 1_000,
  });

  const layouts = describeBakaReplyMessages(messages, isVisibleMessage);
  const shownHeaders = messages
    .filter((message) => {
      const layout = layouts.get(message.sequence);
      return Boolean(layout?.isFirstVisibleInGroup) && layout.groupIndex !== firstHeader.groupIndex;
    })
    .map((message) => message.sequence);

  assert.deepEqual(shownHeaders, [4]);
});

test('inline summary emphasis stays muted at rest on desktop and emphasizes on expand, streaming, settling, failure, abort, or touch', () => {
  assert.equal(
    resolveInlineSummaryEmphasis({
      expanded: false,
      running: false,
      settling: false,
      outcome: 'completed',
      touchOrTerminal: false,
    }),
    'muted',
  );

  for (const state of [
    { expanded: true, running: false, outcome: 'completed' },
    { expanded: false, running: true, outcome: null },
    { expanded: false, running: false, settling: true, outcome: 'completed' },
    { expanded: false, running: false, outcome: 'failed' },
    { expanded: false, running: false, outcome: 'aborted' },
    { expanded: false, running: false, outcome: 'completed', touchOrTerminal: true },
  ]) {
    assert.equal(resolveInlineSummaryEmphasis(state), 'emphasized');
  }
});

test('narrow-width header layout stacks recordButton and summary cleanly across 340px-632px widths', () => {
  // Unmerged header preserves 340px recordButton stacking threshold
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 380,
      showRecord: true,
      hasInlineSummary: false,
      hasTrailing: false,
    }),
    { stackRecord: false, stackSummary: false, compactTrailing: false },
  );
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 330,
      showRecord: true,
      hasInlineSummary: false,
      hasTrailing: false,
    }),
    { stackRecord: true, stackSummary: false, compactTrailing: false },
  );

  // 380px with inline summary only: stays on one clean row
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 380,
      showRecord: false,
      hasInlineSummary: true,
      hasTrailing: false,
    }),
    { stackRecord: false, stackSummary: false, compactTrailing: false },
  );

  // 380px with recordButton + inlineSummary (no trailing): recordButton drops to row 2, summary stays on row 1
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 380,
      showRecord: true,
      hasInlineSummary: true,
      hasTrailing: false,
    }),
    { stackRecord: true, stackSummary: false, compactTrailing: false },
  );

  // 380px with recordButton + inlineSummary + trailing: record stacks to row 2, summary stays inline on row 1, trailing compacts
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 380,
      showRecord: true,
      hasInlineSummary: true,
      hasTrailing: true,
    }),
    { stackRecord: true, stackSummary: false, compactTrailing: true },
  );

  // Ultra-narrow (<340px) with recordButton + inlineSummary + trailing: summary also stacks cleanly
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 320,
      showRecord: true,
      hasInlineSummary: true,
      hasTrailing: true,
    }),
    { stackRecord: true, stackSummary: true, compactTrailing: true },
  );

  // 480px with recordButton + inlineSummary + trailing: record stacks, summary stays inline, trailing compacts
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 480,
      showRecord: true,
      hasInlineSummary: true,
      hasTrailing: true,
    }),
    { stackRecord: true, stackSummary: false, compactTrailing: true },
  );

  // 632px wide pane: everything fits inline on one row
  assert.deepEqual(
    resolveBakaHeaderLayout({
      width: 632,
      showRecord: true,
      hasInlineSummary: true,
      hasTrailing: true,
    }),
    { stackRecord: false, stackSummary: false, compactTrailing: false },
  );
});
