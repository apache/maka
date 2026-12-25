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
import { Buffer } from 'node:buffer';
import type { AgentHistoryChunk } from '../app/bridge';
import type { HistoryRow } from '../app/state/chat';
import {
  canShowReplyActions,
  canShowSenderMenu,
  moreReplyMenuItems,
} from '../app/screens/chats/replyActions.ts';

function row(text: string, fields: Partial<AgentHistoryChunk> = {}): HistoryRow {
  const first: AgentHistoryChunk = {
    importedTurn: null,
    role: 'assistant',
    field: 'body',
    tool: null,
    finalOutput: true,
    turnId: 'turn-1',
    position: { kind: 'live', sequence: 1, itemIndex: 0, fact: 'fact-1' },
    order: { path: [], itemIndex: 0 },
    offset: 0,
    totalBytes: Buffer.byteLength(text, 'utf8'),
    text,
    ...fields,
  };
  return { key: text, first, last: first, text };
}

const completeRow = (value: HistoryRow) =>
  value.first.offset === 0 &&
  value.last.offset + Buffer.byteLength(value.last.text, 'utf8') === value.last.totalBytes;

test('sender menu and bottom reply actions stay decoupled for historical, live, and folded turns', () => {
  const completed = row('done');
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [completed] },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    true,
  );

  // Unterminated historical turns keep both the sender menu and bottom action row.
  const unterminated = row('historical', {
    runId: 'old-run',
    timing: { startedAt: 1, finished: null },
  });
  for (const activeRunId of [null, 'other-run']) {
    assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
    assert.equal(
      canShowReplyActions({
        selecting: false,
        hasReply: true,
        turn: { bodies: [unterminated] },
        activeRunId,
        isCompleteRow: completeRow,
      }),
      true,
    );
  }

  // Only the active run with unfinished timing hides the bottom action row while keeping the sender menu.
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [unterminated] },
      activeRunId: 'old-run',
      isCompleteRow: completeRow,
    }),
    false,
  );

  // Folded partial-chunk turns stay actionable so withReply can load full bytes on demand.
  const partial = row('partial', { offset: 1 });
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [partial], folded: partial.first },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    true,
  );

  // Non-folded incomplete chunks hide the bottom row while leaving the sender menu available.
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: true }), true);
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: true,
      turn: { bodies: [partial] },
      activeRunId: null,
      isCompleteRow: completeRow,
    }),
    false,
  );

  // Multi-selection and turns without reply content disable both surfaces.
  assert.equal(canShowSenderMenu({ selecting: true, hasReply: true }), false);
  assert.equal(canShowSenderMenu({ selecting: false, hasReply: false }), false);
  assert.equal(
    canShowReplyActions({
      selecting: true,
      hasReply: true,
      turn: { bodies: [completed] },
      isCompleteRow: completeRow,
    }),
    false,
  );
  assert.equal(
    canShowReplyActions({
      selecting: false,
      hasReply: false,
      turn: { bodies: [completed] },
      isCompleteRow: completeRow,
    }),
    false,
  );
});

test('More menu removes Copy reply and Share while keeping the other reply actions', () => {
  const menu = [
    { id: 'quote', label: 'Add to quotes' },
    { id: 'copy', label: 'Copy reply' },
    { id: 'details', label: 'Details' },
    { id: 'share:turn-1', label: 'Share or export full reply…' },
    { id: 'ask-side', label: 'Ask Side Question' },
    { id: 'fork', label: 'Fork from this turn' },
    { id: 'select-multiple', label: 'Select messages' },
  ];
  assert.deepEqual(
    moreReplyMenuItems(menu, 'share:turn-1').map((item) => item.id),
    ['quote', 'details', 'ask-side', 'fork', 'select-multiple'],
  );
});
