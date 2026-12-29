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
import { changeRoomMember } from '../app/roomMembership.ts';

const session = { id: 'agent', revision: 7, title: 'Builder', labels: ['code'] };
const remote = { kind: 'add', rootId: 'source', session };
const dedicated = {
  ...remote,
  session: { ...session, homeRoom: { kind: 'local', roomSessionId: 'other' } },
};
const returned = (value) => ({
  reply: {
    receipt: {
      kind: 'recorded',
      outcome: { kind: 'returned', result: { kind: 'success', value } },
    },
  },
});
const addRemote = {
  sessionId: 'room',
  action: { kind: 'add_remote_member', rootId: 'source', sessionId: 'agent' },
};

test('a remote invite waits for the source root to commit promotion before adding', async () => {
  const calls = [];
  const room = {
    async control(method, input) {
      calls.push(['room', method, input]);
      return returned({ kind: 'members_added', added: ['agent'] });
    },
  };
  await changeRoomMember(room, 'room', dedicated, async (rootId) => ({
    async control(method, input) {
      calls.push([rootId, method, input]);
      await Promise.resolve();
      calls.push('committed');
      return returned({ kind: 'committed', session: { ...session, revision: 8 } });
    },
  }));
  assert.deepEqual(calls, [
    [
      'source',
      'metadata',
      {
        sessionId: 'agent',
        expectedRevision: 7,
        title: 'Builder',
        labels: ['code'],
        moveToConversations: true,
      },
    ],
    'committed',
    ['room', 'roomManage', addRemote],
  ]);
});

test('failed or unconfirmed promotion leaves the destination room unchanged', async () => {
  const writes = [];
  const room = { control: async (...args) => writes.push(args) };
  const joined = {
    ...remote,
    session: { ...session, homeRoom: { kind: 'joined', membershipId: 'membership' } },
  };
  for (const result of [
    returned({ kind: 'revision_conflict', expected: 7, actual: 8 }),
    returned({ kind: 'rejected', reason: 'busy' }),
    { reply: { receipt: { kind: 'recorded', outcome: { kind: 'unknown' } } } },
  ]) {
    await assert.rejects(
      changeRoomMember(room, 'room', joined, async () => ({ control: async () => result })),
    );
  }
  await assert.rejects(
    changeRoomMember(room, 'room', joined, async () => {
      throw new Error('source offline');
    }),
    /source offline/,
  );
  assert.deepEqual(writes, []);
});

test('ordinary remote agents and same-root room agents join without a metadata write', async () => {
  const calls = [];
  const room = {
    async control(method, input) {
      calls.push([method, input]);
      return returned({ kind: 'members_added', added: ['agent'] });
    },
  };
  await changeRoomMember(room, 'room', remote, assert.fail);
  await changeRoomMember(room, 'room', { kind: 'add', session: dedicated.session }, assert.fail);
  assert.deepEqual(calls, [
    ['roomManage', addRemote],
    [
      'roomManage',
      { sessionId: 'room', action: { kind: 'add_members', memberSessionIds: ['agent'] } },
    ],
  ]);
});
