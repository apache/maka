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
  buildManageMemorySummary,
  extractManageMemoryError,
  formatMemoryCounts,
  formatMemoryExpiry,
  parseManageMemoryArgs,
  parseManageMemoryResult,
  previewMemoryLine,
  shortMemoryId,
} from '../app/memoryToolCardCore.ts';
import {
  buildRecallArguments,
  buildRecallMaterialArguments,
  buildRecallMoreArguments,
  buildRecallResult,
} from '../app/recallToolCore.ts';

const labels = {
  add: 'Add memory',
  update: 'Update memory',
  delete: 'Delete memory',
  list: 'List memories',
  pinned: 'Pinned',
  unpinned: 'Unpinned',
  pinnedOnly: 'Pinned only',
  expirationCleared: 'Expiration cleared',
  expiresDate: (date) => `Expires ${date}`,
  expiredDate: (date) => `Expired (${date})`,
  expiresInDays: (count) => `Expires in ${count} days`,
  memoriesCount: (count) => `${count} memories`,
  pinnedCount: (count) => `${count} pinned`,
  activeCount: (count) => `${count} active`,
  pinnedRatio: (pinned, max) => `${pinned}/${max} pinned`,
  showingOf: (shown, total) => `Showing ${shown} of ${total}`,
};

const recallLabels = {
  searchQuery: 'Search query',
  filters: 'Filters',
  conversation: 'Conversation',
  timeRange: 'Time range',
  memoryCursor: 'Memory cursor',
  toolHistoryCursor: 'Tool history cursor',
  outputOffset: 'Output offset',
  limit: 'Limit',
  anchorMessage: 'Anchor message',
  contextWindow: 'Context window',
  attachment: 'Attachment',
  lineRange: 'Line range',
  searchConversationHistory: 'Search conversation history',
  noMatchingPassages: 'No matching passages',
  noMatchingMemoriesOrPassages: 'No matching memories or passages',
  conversationPassage: 'Conversation passage',
  recallUserMessage: 'User message',
  agentMessage: 'Agent message',
  tool: 'Tool',
  pinned: 'Pinned',
  someConversationsSkipped: 'Some conversations could not be searched',
  moreMemoriesAvailable: 'More memories available',
  moreToolHistoryAvailable: 'More tool history available',
  matchedMemories: (count) => `Matched memories (${count})`,
  expiresDate: (date) => `Expires ${date}`,
  expiredDate: (date) => `Expired (${date})`,
  formatTime: (ms) => new Date(ms).toISOString().slice(0, 10),
  sessionTitle: (id) => (id === 's_alpha' ? 'Release Checklist' : undefined),
};

test('shortMemoryId and previewMemoryLine normalize IDs and collapse multiline previews', () => {
  assert.equal(shortMemoryId('m_9f3a2c10abcd'), 'm_9f3a2c10');
  assert.equal(shortMemoryId('9f3a-2c10-aabb-ccdd'), 'm_9f3a2c10');
  assert.equal(previewMemoryLine('  Line 1\n\tLine 2  '), 'Line 1 Line 2');
  assert.equal(previewMemoryLine('a'.repeat(52), 10), 'aaaaaaaaaa…');
});

test('ManageMemory add summarizes pinned badge, short ID, preview, and counts', () => {
  const args = parseManageMemoryArgs({
    action: 'add',
    content: 'Prefer concise deployment reports with commit SHAs',
    pinned: true,
    expiresInDays: 14,
  });
  const result = parseManageMemoryResult({
    ok: true,
    id: 'm_9f3a2c10',
    pinned: true,
    expiresAt: new Date(2027, 0, 15, 23, 59, 59, 999).getTime(),
    counts: { pinned: 3, maxPinned: 20, hot: 9, total: 12 },
  });
  const summary = buildManageMemorySummary(args, result, labels, new Date(2026, 11, 26).getTime());
  assert.deepEqual(summary, {
    actionLabel: 'Add memory',
    pinnedBadge: true,
    detail: 'm_9f3a2c10 · Prefer concise deployment reports with commit SHAs',
    fullText:
      'Add memory · Pinned · m_9f3a2c10 · Prefer concise deployment reports with commit SHAs',
  });
  assert.equal(formatMemoryCounts(result.counts, labels), '12 memories · 9 active · 3/20 pinned');
  assert.deepEqual(
    formatMemoryExpiry(result.expiresAt, args, labels, new Date(2026, 11, 26).getTime()),
    { text: 'Expires 2027-01-15', expired: false },
  );
  assert.deepEqual(
    formatMemoryExpiry(result.expiresAt, args, labels, new Date(2027, 1, 1).getTime()),
    { text: 'Expired (2027-01-15)', expired: true },
  );
});

test('ManageMemory update covers content edit, unpinning, expiry clearing, and pending state', () => {
  const unpinArgs = parseManageMemoryArgs({ action: 'update', id: 'm_11223344', pinned: false });
  const unpinRes = parseManageMemoryResult({
    ok: true,
    id: 'm_11223344',
    pinned: false,
    counts: { pinned: 2, maxPinned: 20, hot: 8, total: 12 },
  });
  assert.deepEqual(buildManageMemorySummary(unpinArgs, unpinRes, labels), {
    actionLabel: 'Update memory',
    pinnedBadge: false,
    detail: 'm_11223344 · Unpinned',
    fullText: 'Update memory · m_11223344 · Unpinned',
  });

  const clearArgs = parseManageMemoryArgs({
    action: 'update',
    id: '112233445566',
    clearExpiry: true,
  });
  // Unconfirmed/failed updates must not show completion badges like Expiration cleared or Pinned.
  assert.deepEqual(buildManageMemorySummary(clearArgs, null, labels), {
    actionLabel: 'Update memory',
    pinnedBadge: false,
    detail: 'm_11223344',
    fullText: 'Update memory · m_11223344',
  });
  const clearConfirmed = parseManageMemoryResult({
    ok: true,
    id: 'm_11223344',
    pinned: false,
    counts: { pinned: 2, maxPinned: 20, hot: 8, total: 12 },
  });
  assert.deepEqual(buildManageMemorySummary(clearArgs, clearConfirmed, labels), {
    actionLabel: 'Update memory',
    pinnedBadge: false,
    detail: 'm_11223344 · Unpinned',
    fullText: 'Update memory · m_11223344 · Unpinned',
  });
  const failedPinAdd = parseManageMemoryArgs({
    action: 'add',
    content: 'Attempted pinned memory over cap',
    pinned: true,
  });
  assert.deepEqual(buildManageMemorySummary(failedPinAdd, null, labels), {
    actionLabel: 'Add memory',
    pinnedBadge: false,
    detail: 'Attempted pinned memory over cap',
    fullText: 'Add memory · Attempted pinned memory over cap',
  });
});

test('ManageMemory delete and list summarize total, pinned, and filtered subset cleanly', () => {
  const delArgs = parseManageMemoryArgs({ action: 'delete', id: 'm_deadbeef' });
  const delRes = parseManageMemoryResult({
    ok: true,
    id: 'm_deadbeef',
    counts: { pinned: 2, maxPinned: 20, hot: 7, total: 11 },
  });
  assert.deepEqual(buildManageMemorySummary(delArgs, delRes, labels), {
    actionLabel: 'Delete memory',
    pinnedBadge: false,
    detail: 'm_deadbeef',
    fullText: 'Delete memory · m_deadbeef',
  });

  const listAll = buildManageMemorySummary(
    parseManageMemoryArgs({ action: 'list' }),
    parseManageMemoryResult({
      ok: true,
      counts: { pinned: 3, maxPinned: 20, hot: 5, total: 5 },
      entries: Array.from({ length: 5 }, (_, idx) => ({
        id: `m_0000000${idx}`,
        content: `Fact ${idx}`,
        pinned: idx < 3,
        source: idx === 0 ? 'user' : 'baka',
        createdAt: 1700000000000,
      })),
    }),
    labels,
  );
  assert.equal(listAll.fullText, 'List memories · 5 memories · 3 pinned');

  const listFiltered = buildManageMemorySummary(
    parseManageMemoryArgs({ action: 'list', query: 'rust', pinnedOnly: true }),
    parseManageMemoryResult({
      ok: true,
      counts: { pinned: 3, maxPinned: 20, hot: 9, total: 12 },
      entries: [
        {
          id: 'm_a1b2c3d4',
          content: 'Use RUSTUP_TOOLCHAIN=1.101.0 for CI',
          pinned: true,
          source: 'baka',
          createdAt: 1700000000000,
        },
      ],
    }),
    labels,
  );
  assert.equal(
    listFiltered.fullText,
    'List memories · rust · Pinned only · Showing 1 of 12 · 3 pinned',
  );
});

test('ManageMemory failure extraction preserves backend error causes', () => {
  assert.equal(
    extractManageMemoryError({ kind: 'failed', message: 'pinned memory limit reached (20/20)' }),
    'pinned memory limit reached (20/20)',
  );
  assert.equal(
    extractManageMemoryError('ManageMemory is unavailable in Rooms and non-DM group chats'),
    'ManageMemory is unavailable in Rooms and non-DM group chats',
  );
  assert.equal(parseManageMemoryResult({ kind: 'failed', message: 'memory not found' }), null);
});

test('Recall arguments format Baka v2 cursors and filters cleanly', () => {
  const sections = buildRecallArguments(
    {
      terms: ['deploy', 'cargo'],
      session_id: 's_alpha',
      since: Date.UTC(2026, 11, 1),
      until: Date.UTC(2026, 11, 26),
      limit: 5,
      facts_after: 42,
      tool_before: 180,
      output_offset: 1200,
    },
    recallLabels,
  );
  assert.deepEqual(sections, [
    { label: 'Search query', text: 'deploy, cargo' },
    {
      label: 'Filters',
      text: 'Conversation: Release Checklist · Time range: 2026-12-01 → 2026-12-26 · Limit: 5 · Memory cursor: #42 · Tool history cursor: #180 · Output offset: 1200',
    },
  ]);
});

test('Recall result renders matched Baka memory facts without falsely showing no matching passages', () => {
  const sections = buildRecallResult(
    {
      facts: [
        {
          id: 'm_9f3a2c10',
          content: 'Release branch uses RUSTUP_TOOLCHAIN=1.101.0',
          pinned: true,
          source: 'baka',
          expiresAt: new Date(2027, 0, 10, 23, 59, 59, 999).getTime(),
          createdAt: 1700000000000,
          updatedAt: 1700000000000,
        },
      ],
      next_facts_after: 77,
      next_tool_before: 312,
      passages: [],
      searched_every_session: true,
      gaps: [],
    },
    false,
    recallLabels,
    new Date(2026, 11, 26).getTime(),
  );
  assert.deepEqual(sections, [
    {
      label: 'Matched memories (1)',
      text: '[m_9f3a2c10 · Pinned · Expires 2027-01-10] Release branch uses RUSTUP_TOOLCHAIN=1.101.0',
    },
    {
      label: 'Filters',
      text: 'More memories available (Memory cursor: #77) · More tool history available (Tool history cursor: #312)',
    },
  ]);

  const empty = buildRecallResult(
    { facts: [], passages: [], searched_every_session: true, gaps: [] },
    false,
    recallLabels,
  );
  assert.deepEqual(empty, [
    { label: 'Search conversation history', text: 'No matching memories or passages' },
  ]);
});

test('Recall parses production DurableToolProjection::Text and suppresses false unsearched warning on tool pagination', () => {
  const productionText = [
    'Search complete: false',
    'Memory fact: {"id":"m_9f3a2c10","content":"Release branch uses RUSTUP_TOOLCHAIN=1.101.0","pinned":true,"source":"baka","createdAt":1700000000000,"updatedAt":1700000000000}',
    'Continue facts with facts_after=77',
    'Continue older tool messages with tool_before=312',
    '',
    'Ranked anchors (2):',
    '1. session_id=s_alpha anchor_message_id=msg_1 role=User matched=["cargo"] (Release Checklist)',
    '2. session_id=s_beta anchor_message_id=msg_2 role=Assistant matched=["cargo"] (Build Notes)',
    '',
    'Session: Release Checklist (s_alpha)',
    'Anchor: msg_1',
    'Original: SessionRead({"sessionId":"s_alpha"})',
    'More before: false; more after: true',
    '',
    'User msg_0:',
    'Context before',
    '',
    'Assistant msg_1 [anchor]:',
    'Run cargo test with toolchain 1.101.0',
    'Attachment: log.txt (text/plain, 128 bytes); session_id: s_alpha; artifact_id: att_1',
    '',
    'Continue with the same tool arguments and output_offset=4096',
  ].join('\n');

  const sections = buildRecallResult(productionText, false, recallLabels);
  assert.deepEqual(sections, [
    {
      label: 'Matched memories (1)',
      text: '[m_9f3a2c10 · Pinned] Release branch uses RUSTUP_TOOLCHAIN=1.101.0',
    },
    {
      label: 'Release Checklist',
      text: 'Run cargo test with toolchain 1.101.0',
    },
    {
      label: 'Filters',
      text: 'More memories available (Memory cursor: #77) · More tool history available (Tool history cursor: #312) · Output offset: 4096',
    },
  ]);

  // Context mode (RecallMore) preserves surrounding messages from text projection.
  const contextSections = buildRecallResult(productionText, true, recallLabels);
  assert.deepEqual(contextSections?.slice(1, 3), [
    { label: 'User message', text: 'Context before' },
    { label: 'Release Checklist', text: 'Run cargo test with toolchain 1.101.0' },
  ]);

  // Real search gaps still emit the warning even when paginated.
  const withGap = buildRecallResult(
    [
      'Search complete: false',
      'Continue older tool messages with tool_before=100',
      'Session s_corrupt could not be indexed',
    ].join('\n'),
    false,
    recallLabels,
  );
  assert.equal(withGap?.at(-1)?.tone, 'warning');
  assert.match(withGap?.at(-1)?.text ?? '', /Some conversations could not be searched/);
  assert.match(withGap?.at(-1)?.text ?? '', /Session s_corrupt could not be indexed/);

  // Mid-page continuation chunks without header return null so raw text fallback applies.
  assert.equal(buildRecallResult('continued plain text without header', false, recallLabels), null);
});

test('Recall and RecallMore parse ToolCall, ToolResult, Compaction, and Failure headers accurately', () => {
  const toolRolesProjection = [
    'Search complete: true',
    '',
    'Session: Build Debug (s_debug)',
    'Anchor: msg_tool_res',
    'Original: SessionRead({"sessionId":"s_debug"})',
    'More before: false; more after: false',
    '',
    'User msg_u1:',
    'Check the build failure',
    '',
    'ToolCall msg_tool_call:',
    'Shell({"command":"cargo test"})',
    '',
    'ToolResult msg_tool_res [anchor]:',
    'error[E0308]: mismatched types',
    '',
    'Compaction msg_compact:',
    'Compacted summary of build debug',
    '',
    'Failure msg_fail:',
    'Provider timeout after 30s',
  ].join('\n');

  // Recall anchor-only mode must capture ToolResult anchor text instead of returning empty text.
  assert.deepEqual(buildRecallResult(toolRolesProjection, false, recallLabels), [
    { label: 'Build Debug', text: 'error[E0308]: mismatched types' },
  ]);

  // RecallMore context mode must keep each role separate instead of merging into the prior User message.
  assert.deepEqual(buildRecallResult(toolRolesProjection, true, recallLabels), [
    { label: 'User message', text: 'Check the build failure' },
    { label: 'Tool', text: 'Shell({"command":"cargo test"})' },
    { label: 'Build Debug', text: 'error[E0308]: mismatched types' },
    { label: 'Agent message', text: 'Compacted summary of build debug' },
    { label: 'Tool', text: 'Provider timeout after 30s' },
  ]);
});

test('RecallMore and RecallMaterial show request context while pending and hide once returned', () => {
  assert.deepEqual(
    buildRecallMoreArguments(
      { session_id: 's_alpha', anchor_message_id: 'msg_42', before: 4, after: 6 },
      false,
      recallLabels,
    ),
    [
      {
        label: 'Filters',
        text: 'Conversation: Release Checklist · Anchor message: msg_42 · Context window: -4 / +6',
      },
    ],
  );
  assert.deepEqual(
    buildRecallMoreArguments(
      { session_id: 's_alpha', anchor_message_id: 'msg_42' },
      true,
      recallLabels,
    ),
    [],
  );
  assert.deepEqual(
    buildRecallMaterialArguments(
      { session_id: 's_alpha', artifact_id: 'att_99', offset: 10, limit: 20 },
      false,
      recallLabels,
    ),
    [
      {
        label: 'Attachment',
        text: 'Conversation: Release Checklist · Attachment: att_99 · Line range: 11–30',
      },
    ],
  );
  assert.deepEqual(
    buildRecallMaterialArguments(
      { session_id: 's_alpha', artifact_id: 'att_99' },
      true,
      recallLabels,
    ),
    [],
  );
});
