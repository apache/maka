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
  finishRequest,
  newRequests,
  notificationPress,
  notificationPortrait,
  notificationSlot,
  pendingNotices,
  requestCategory,
  trackTurns,
} from '../app/state/notificationPolicy.ts';
import type { InboxItem } from '../app/state/inbox.ts';
import type { AgentInteractionRecord } from '../app/bridge.ts';

const host = {
  rootId: 'root',
  pairingId: 'aa-bb',
  hostName: 'Mac',
  peerId: 'peer',
  paired: true,
  endpoints: [],
};
const replacement = { ...host, pairingId: 'cc-dd' };
function row(requestId: string, kind: InboxItem['summary']['kind']): InboxItem {
  return {
    requestId,
    key: requestId,
    rootId: 'root',
    hostName: 'Mac',
    workspaceName: '',
    sessionId: 'chat',
    sessionTitle: 'Review',
    generation: 2,
    summary: { kind, requestId, toolUseId: 'tool' },
    record: null,
  };
}
const record: AgentInteractionRecord = {
  requestId: 'new:2',
  execution: { sessionId: 'chat', runId: 'run', turnId: 'turn' },
  createdAt: 1,
  request: { kind: 'question', toolUseId: 'tool', questions: [] },
  outcome: null,
};

test('snoozing retires only the matching banner; resolution retires its reminder, not siblings', () => {
  for (const kind of ['permissions', 'question'] as const) {
    const old = row('old', kind);
    const next = row('new:2', kind);
    const items = [old, next];
    assert.deepEqual([...newRequests([old], items)], [next]);
    const category = kind === 'question' ? 'questions' : 'approvals';
    assert.equal(requestCategory(next), category);
    const group = 'maka:' + category + ':aa-bb:chat';
    const banner = notificationSlot(group, next.requestId);
    assert.equal(banner.id, group + ':new%3A2');
    const reminder = notificationSlot(group, next.requestId, true, next.requestId);
    assert.equal(reminder.id, banner.id + ':later');
    assert.equal(reminder.retire, banner.key);
    assert.notEqual(reminder.key, banner.key);
    assert.deepEqual(
      [banner, reminder].filter((slot) => slot.dismissOnView),
      [banner],
    );
    assert.equal(notificationSlot(group, next.requestId, true, old.requestId).retire, undefined);
    const notices = [next, old].map(
      (item) =>
        ({
          category,
          sessionId: item.sessionId,
          requestId: item.requestId,
        }) as const,
    );
    assert.deepEqual(notices.filter(pendingNotices([old])), [notices[1]]);
    for (const id of [banner.id, reminder.id]) {
      const press = id + ':action:view';
      const read = notificationPress(press, [host], { root: items });
      assert.equal(read.kind, 'read');
      assert.equal(read.action, 'view');
      assert.deepEqual(read.input, { sessionId: 'chat', requestId: 'new:2' });
      assert.equal(notificationPress(press, [host], { root: [old] }).kind, 'unavailable');
      assert.equal(notificationPress(press, [replacement], { root: items }).kind, 'ignore');
      assert.equal(
        notificationPress(press, [host, { ...host, rootId: 'other' }], { root: items }).kind,
        'ignore',
      );
    }
  }
});

test('only the original pending request on the same connection can produce a review or reminder', () => {
  const item = row('new:2', 'question');
  const root = [row('old', 'question'), item];
  for (const action of ['remind', 'view']) {
    const id =
      'maka:questions:aa-bb:chat:new%3A2' +
      (action === 'view' ? ':later' : '') +
      ':action:' +
      action;
    const read = notificationPress(id, [host], { root });
    assert.equal(read.kind, 'read');
    assert.deepEqual(
      [read.rootId, read.generation, read.input],
      ['root', 2, { sessionId: 'chat', requestId: 'new:2' }],
    );
    assert.deepEqual(
      finishRequest(read, record, host, 2, root),
      action === 'view'
        ? { kind: 'view', review: { item: { ...item, record }, binding: 'aa-bb' } }
        : {
            kind: 'remind',
            item,
            category: 'questions',
            notice: { requestId: 'new:2', later: true },
          },
    );
    for (const stale of [
      null,
      {
        ...record,
        outcome: { kind: 'question_answer' as const, answers: ['yes'], committedAt: 2 },
      },
      { ...record, requestId: 'old' },
      { ...record, execution: { ...record.execution, sessionId: 'other' } },
    ])
      assert.equal(finishRequest(read, stale, host, 2, root), undefined);
    assert.equal(finishRequest(read, record, replacement, 2, root), undefined);
    assert.equal(finishRequest(read, record, host, 3, root), undefined);
    assert.equal(finishRequest(read, record, host, 2, [root[0]]), undefined);
    assert.equal(finishRequest(read, record, host, 2, [{ ...item, generation: 3 }]), undefined);
  }
});

test('iOS turn alerts skip history, replay and unfenced watches', () => {
  const { end } = trackTurns(5);
  const ended = (sequence: number) => ({ sequence, fact: { kind: 'ended', failed: false } });
  assert.deepEqual(trackTurns(undefined).end([ended(6)]), []);
  assert.deepEqual(end([ended(5), { sequence: 6, fact: { kind: 'opened' } }]), []);
  assert.deepEqual(end([ended(7), ended(8)]), [ended(8)]);
  assert.deepEqual(end([ended(8)]), []);
});

test('only a known public session on the live generation may attach the iPhone portrait', () => {
  const source = { ...row('r', 'question'), incognito: false };
  const local = { kind: 'preset', shape: 'cat', color: 'sky' } as const;
  assert.deepEqual(notificationPortrait(source, 2, local), { generation: 2, avatar: local });
  for (const generation of [undefined, 1, 3])
    assert.equal(notificationPortrait(source, generation, local), undefined);
  for (const incognito of [undefined, true])
    assert.equal(notificationPortrait({ ...source, incognito }, 2, local), undefined);
  for (const value of [undefined, null])
    assert.equal(notificationPortrait(source, 2, value), undefined);
});
