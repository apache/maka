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
  firstVisibleBakaGroupHeader,
  resolveInlineSummaryVisibility,
  resolveMergedSummaryHeaders,
} from '../app/compactTurnHeaderCore.ts';
import { groupBakaChatTurns, quietGroupKey } from '../app/bakaQuietRuns.ts';
import { describeBakaReplyMessages } from '../app/bakaTranscriptCore.ts';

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

test('merges foldable single-turn summary with immediately following Baka reply in both collapsed and expanded states', () => {
  const collapsed = [
    { kind: 'row', key: 'row/u1', rowId: 'u1' },
    { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
    { kind: 'baka', key: 'baka/t1', turnId: 't1' },
  ];
  const expanded = [
    { kind: 'row', key: 'row/u1', rowId: 'u1' },
    { kind: 'summary', key: 'turn/t1', turnKey: 't1' },
    { kind: 'process', key: 'proc/t1/1', group: { turnKey: 't1' }, nested: false },
    { kind: 'process', key: 'proc/t1/2', group: { turnKey: 't1' }, nested: false },
    { kind: 'baka', key: 'baka/t1', turnId: 't1' },
  ];

  const options = {
    enabled: true,
    hasVisibleBakaReply: () => true,
    isSummaryFoldable: () => true,
  };

  for (const entries of [collapsed, expanded]) {
    const merged = resolveMergedSummaryHeaders(entries, options);
    assert.equal(merged.summaryToBakaTurnId.get('turn/t1'), 't1');
    assert.equal(merged.bakaTurnIdToSummaryKey.get('t1'), 'turn/t1');
  }
});

test('merges quietSummary with its trailing Baka reply across collapsed, expanded, and nested sub-turn states', () => {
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

  const options = {
    enabled: true,
    hasVisibleBakaReply: (turnId) => turnId === 't2',
    isSummaryFoldable: () => true,
  };

  for (const [groupOpen, subTurnOpen] of [
    [false, false],
    [true, false],
    [true, true],
  ]) {
    const entries = buildEntries(groupOpen, subTurnOpen);
    const merged = resolveMergedSummaryHeaders(entries, options);
    assert.equal(merged.summaryToBakaTurnId.get(groupKey), 't2');
    assert.equal(merged.bakaTurnIdToSummaryKey.get('t2'), groupKey);
  }
});

test('keeps pure-process turns and invisible Baka replies unmerged so collapse/expand trigger stays visible', () => {
  const entries = [
    { kind: 'summary', key: 'turn/pure', turnKey: 'pure' },
    { kind: 'summary', key: 'turn/unanswered', turnKey: 'unanswered' },
    { kind: 'bakaNote', key: 'baka/unanswered/note', turnId: 'unanswered' },
    { kind: 'quietSummary', key: 'quiet/q1', turnKeys: ['q1', 'q2'] },
    { kind: 'summary', key: 'turn/empty', turnKey: 'empty' },
    { kind: 'baka', key: 'baka/empty', turnId: 'empty' },
  ];

  const merged = resolveMergedSummaryHeaders(entries, {
    enabled: true,
    hasVisibleBakaReply: (turnId) => turnId !== 'empty',
    isSummaryFoldable: () => true,
  });

  assert.equal(merged.summaryToBakaTurnId.size, 0);
  assert.equal(merged.bakaTurnIdToSummaryKey.size, 0);
});

test('does not merge when disabled, non-foldable, turn mismatched, separated by visible row, or separated by boundary', () => {
  const base = [
    { kind: 'summary', key: 'turn/nonfold', turnKey: 'nonfold' },
    { kind: 'baka', key: 'baka/nonfold', turnId: 'nonfold' },
    { kind: 'summary', key: 'turn/mismatch', turnKey: 'mismatch' },
    { kind: 'baka', key: 'baka/other', turnId: 'other' },
    { kind: 'summary', key: 'turn/midrow', turnKey: 'midrow' },
    { kind: 'row', key: 'row/mid', rowId: 'mid' },
    { kind: 'baka', key: 'baka/midrow', turnId: 'midrow' },
    { kind: 'summary', key: 'turn/divider', turnKey: 'divider' },
    { kind: 'baka', key: 'baka/divider', turnId: 'divider' },
  ];

  const merged = resolveMergedSummaryHeaders(base, {
    enabled: true,
    hasVisibleBakaReply: () => true,
    isSummaryFoldable: (turnKey) => turnKey !== 'nonfold',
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
      isSummaryFoldable: () => true,
    },
  );
  assert.equal(disabled.summaryToBakaTurnId.size, 0);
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

test('inline summary visibility hides by default on desktop completed collapsed state and stays visible when expanded, streaming, settling, failed, aborted, or touch', () => {
  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: false,
      settling: false,
      outcome: 'completed',
      touchOrTerminal: false,
    }),
    'hover-reveal',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: true,
      running: false,
      outcome: 'completed',
    }),
    'always',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: true,
      outcome: null,
    }),
    'always',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: false,
      settling: true,
      outcome: 'completed',
    }),
    'always',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: false,
      outcome: 'failed',
    }),
    'always',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: false,
      outcome: 'aborted',
    }),
    'always',
  );

  assert.equal(
    resolveInlineSummaryVisibility({
      expanded: false,
      running: false,
      outcome: 'completed',
      touchOrTerminal: true,
    }),
    'always',
  );
});
