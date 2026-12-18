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
  HistoryRows,
  mergeHistoryPage,
  pruneConversationWindowStates,
  stableRowId,
} from '../app/history.ts';

const cell = (value) => () => value;

const liveRow = (sequence, messageId, turnId, role = 'assistant') => ({
  key: `live:${sequence}:${messageId}:0:body`,
  messageId,
  turnId,
  position: { kind: 'live', sequence, fact: messageId, itemIndex: 0 },
  field: 'body',
  role,
  fragments: [{ offset: 0, text: `msg-${messageId}` }],
  text: `msg-${messageId}`,
});

test('pruneConversationWindowStates drops evicted default state and preserves active, live, and user-modified state', () => {
  const history = new HistoryRows();
  const changed = mergeHistoryPage(
    [
      {
        position: { kind: 'live', sequence: 10, fact: 'f-in', itemIndex: 0 },
        field: 'body',
        role: 'assistant',
        messageId: 'm-in',
        turnId: 'turn-in',
        offset: 0,
        text: 'in window',
        totalBytes: 9,
      },
    ],
    () => undefined,
    false,
    10,
  );
  history.put(changed);
  const inWindowId = stableRowId(changed[0]);

  const bgLiveRow = liveRow(20, 'm-live', 'turn-live');
  const liveById = new Map([['m-live:body', bgLiveRow]]);
  const pendingIds = new Set(['pending-1']);
  const entriesByKey = new Map([
    ['sources:m-in', { kind: 'sources' }],
    ['group-active', { kind: 'process' }],
  ]);
  const projectedTurns = new Set(['turn-projected']);

  const rowStates = new Map([
    [inWindowId, { expanded: cell(false), sourceMode: cell(false), edit: cell(null) }],
    ['m-live:body', { expanded: cell(false), sourceMode: cell(false) }],
    ['pending-1', { expanded: cell(false), sourceMode: cell(false) }],
    ['sources:m-in', { expanded: cell(false), sourceMode: cell(false) }],
    ['m-evicted-default:body', { expanded: cell(false), sourceMode: cell(false) }],
    [
      'm-evicted-default-edit-null:body',
      { expanded: cell(false), sourceMode: cell(false), edit: cell(null) },
    ],
    ['m-evicted-expanded:body', { expanded: cell(true), sourceMode: cell(false) }],
    ['m-evicted-source:body', { expanded: cell(false), sourceMode: cell(true) }],
    [
      'm-evicted-editing:body',
      { expanded: cell(false), sourceMode: cell(false), edit: cell({ draft: 'hi' }) },
    ],
  ]);

  const turnStates = new Map([
    ['turn-in', { expanded: cell(null) }],
    ['turn-live', { expanded: cell(null) }],
    ['turn-projected', { expanded: cell(null) }],
    ['turn-evicted-default', { expanded: cell(null) }],
    ['turn-evicted-expanded', { expanded: cell(true) }],
    ['turn-evicted-collapsed', { expanded: cell(false) }],
  ]);

  const groupStates = new Map([
    ['group-active', { open: cell(false), following: cell(false) }],
    ['group-evicted-default', { open: cell(false), following: cell(false) }],
    ['group-evicted-open', { open: cell(true), following: cell(false) }],
    ['group-evicted-following', { open: cell(false), following: cell(true) }],
    ['group-evicted-reveal', { open: cell(false), following: cell(false), revealRow: 'r1' }],
    ['group-evicted-mounted', { open: cell(false), following: cell(false), list: {} }],
  ]);

  pruneConversationWindowStates({
    rowStates,
    turnStates,
    groupStates,
    history,
    liveById,
    liveRows: [bgLiveRow],
    pendingIds,
    entriesByKey,
    projectedTurns,
  });

  assert.deepEqual(
    [...rowStates.keys()].sort(),
    [
      'm-evicted-editing:body',
      'm-evicted-expanded:body',
      'm-evicted-source:body',
      inWindowId,
      'm-live:body',
      'pending-1',
      'sources:m-in',
    ].sort(),
  );
  assert.deepEqual([...turnStates.keys()].sort(), [
    'turn-evicted-collapsed',
    'turn-evicted-expanded',
    'turn-in',
    'turn-live',
    'turn-projected',
  ]);
  assert.deepEqual([...groupStates.keys()].sort(), [
    'group-active',
    'group-evicted-following',
    'group-evicted-mounted',
    'group-evicted-open',
    'group-evicted-reveal',
  ]);
});
