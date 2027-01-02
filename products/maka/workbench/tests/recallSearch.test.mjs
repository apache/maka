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
  catalogQuery,
  mergeMatches,
  recallMatches,
  searchDestination,
  searchSubject,
  taskMatches,
} from '../app/recallSearchCore.ts';

const conversation = { id: 'c', kind: 'agent', title: 'Build', updatedAt: 12, archived: false };
const room = { id: 'r', kind: 'room', title: 'Review', updatedAt: 16, archived: false };
const archive = { ...conversation, id: 'old', archived: true };
const oldRoom = { ...room, id: 'old-room', archived: true };
const page = {
  titles: [conversation, room, archive, oldRoom],
  passages: [room, conversation, oldRoom, archive].map((session) => ({
    session,
    anchorMessageId: 'msg-' + session.id,
    anchorPosition: { kind: 'live', sequence: 31, fact: 'user', itemIndex: 2 },
    through: 44,
  })),
};

test('each scope filters both titles and passages without moving a matching passage to another session', () => {
  const ids = (scope) =>
    recallMatches(page, scope).map((hit) =>
      hit.kind === 'title' ? hit.session.id : hit.passage.anchorMessageId,
    );
  assert.deepEqual(ids('rooms'), ['r', 'msg-r']);
  assert.deepEqual(ids('conversations'), ['c', 'msg-c']);
  assert.deepEqual(ids('archived'), ['old', 'old-room', 'msg-old-room', 'msg-old']);
  assert.deepEqual(ids('all'), [
    'c',
    'r',
    'old',
    'msg-r',
    'msg-c',
    'msg-old-room',
    'msg-old',
    'old-room',
  ]);
  assert.deepEqual(searchDestination('remote', recallMatches(page, 'rooms')[1]), {
    ref: { rootId: 'remote', sessionId: 'r', kind: 'room' },
    anchor: {
      messageId: 'msg-r',
      position: { kind: 'live', sequence: 31, fact: 'user', itemIndex: 2 },
      through: 44,
    },
  });
});

test('room agent search keeps the member and passage address alongside the room route', () => {
  const session = { ...conversation, homeRoomSessionId: 'room-id' };
  const hits = recallMatches(
    {
      titles: [session],
      passages: [{ ...page.passages[1], session }],
    },
    'all',
  );
  const member = {
    ref: { rootId: 'desk', sessionId: 'c', kind: 'agent' },
    homeRoomSessionId: 'room-id',
  };
  assert.deepEqual(
    hits.map((hit) => searchDestination('desk', hit)),
    [
      member,
      {
        ...member,
        anchor: {
          messageId: 'msg-c',
          position: { kind: 'live', sequence: 31, fact: 'user', itemIndex: 2 },
          through: 44,
        },
      },
    ],
  );
});

test('within a single conversation, even an archived one, only passages are navigable', () => {
  const hits = recallMatches({ titles: [archive], passages: [page.passages[3]] }, 'within');
  assert.deepEqual(
    hits.map((row) => searchDestination('desk', row)),
    [
      {
        ref: { rootId: 'desk', sessionId: 'old', kind: 'agent' },
        anchor: {
          messageId: 'msg-old',
          position: { kind: 'live', sequence: 31, fact: 'user', itemIndex: 2 },
          through: 44,
        },
      },
    ],
  );
});

test('empty queries page rooms and include archived child conversations and rooms', () => {
  assert.deepEqual(catalogQuery('rooms'), {
    kind: 'room',
    filter: 'all',
    rootsOnly: true,
    position: { kind: 'start' },
  });
  assert.deepEqual(catalogQuery('archived', 'next'), {
    kind: null,
    filter: 'archived',
    rootsOnly: false,
    position: { kind: 'after', cursor: 'next' },
  });
});

test('task names open the priority member, member names narrow that choice and standalone tasks open their owner', () => {
  const snapshot = {
    rootId: 'manager',
    sessionId: 'owner',
    items: [
      {
        title: 'Build',
        members: [
          { rootId: 'one', sessionId: 'c', title: 'Compiler', waiting: true },
          { rootId: 'two', sessionId: 'd', title: 'Linker' },
        ],
      },
      { title: 'Review', members: [] },
    ],
  };
  const targets = (term) =>
    taskMatches(snapshot, [term], false, () => true).map(
      (row) => searchDestination('remote', row).ref,
    );
  assert.deepEqual(targets('BUILD'), [{ rootId: 'one', sessionId: 'c', kind: 'agent' }]);
  assert.deepEqual(targets('link'), [{ rootId: 'two', sessionId: 'd', kind: 'agent' }]);
  assert.deepEqual(targets('Review'), [{ rootId: 'manager', sessionId: 'owner', kind: 'agent' }]);
});

test('search prefers a reachable member and keeps offline hits tied to their own computer', () => {
  const remote = { rootId: 'studio', sessionId: 'c', title: 'Compiler', waiting: true };
  const local = { rootId: 'desk', sessionId: 'c', title: 'Linker' };
  const snapshot = {
    rootId: 'desk',
    sessionId: 'owner',
    items: [{ title: 'Build', members: [remote, local] }],
  };
  const target = (term) => taskMatches(snapshot, [term], false, (root) => root === 'desk')[0].ref;
  assert.deepEqual(target('Build'), { rootId: 'desk', sessionId: 'c', kind: 'agent' });
  assert.deepEqual(target('Compiler'), { rootId: 'studio', sessionId: 'c', kind: 'agent' });
});

test('all keeps distinct titles and message anchors when a task shares a conversation', () => {
  const tasks = taskMatches(
    {
      rootId: 'manager',
      items: [
        {
          title: 'Build',
          updatedAt: 13,
          members: [{ rootId: 'desk', sessionId: 'c', title: 'Build' }],
        },
      ],
    },
    null,
    true,
    () => true,
  );
  const titles = recallMatches({ titles: [conversation, room], passages: [] }, 'all');
  const elsewhere = mergeMatches('other', tasks, titles, false);
  assert.deepEqual(
    elsewhere.map((row) => searchDestination('other', row).ref),
    [
      { rootId: 'desk', sessionId: 'c', kind: 'agent' },
      { rootId: 'other', sessionId: 'c', kind: 'agent' },
      { rootId: 'other', sessionId: 'r', kind: 'room' },
    ],
  );
  const recent = mergeMatches('desk', tasks, titles, true);
  assert.deepEqual(
    recent.map((row) => searchDestination('desk', row).ref),
    [
      { rootId: 'desk', sessionId: 'r', kind: 'room' },
      { rootId: 'desk', sessionId: 'c', kind: 'agent' },
    ],
  );
  const hits = mergeMatches('desk', tasks, recallMatches(page, 'all'), false);
  assert.deepEqual(
    hits.map((row) => {
      const target = searchDestination('desk', row);
      return target.anchor?.messageId ?? target.ref.sessionId;
    }),
    ['c', 'r', 'old', 'msg-r', 'msg-c', 'msg-old-room', 'msg-old', 'old-room'],
  );
});

test('recent search ranks navigable tasks by update time before limiting board results', () => {
  const tasks = Array.from({ length: 13 }, (_, i) => ({
    title: `Build ${i}`,
    updatedAt: i === 12 ? 50 : 20 - i,
    members: [{ rootId: 'desk', sessionId: `s${i}` }],
  }));
  const snapshot = {
    rootId: 'desk',
    items: [...tasks, { title: 'Unlinked', updatedAt: 60, members: [] }],
  };
  const recent = taskMatches(snapshot, null, true, () => true);
  const hits = mergeMatches('desk', recent, [], true);
  assert.deepEqual(
    hits.map((hit) => searchDestination('desk', hit).ref.sessionId),
    ['s12', ...tasks.slice(0, 11).map((task) => task.members[0].sessionId)],
  );
  assert.deepEqual(
    taskMatches(snapshot, ['build'], false, () => true).map((hit) => hit.item),
    tasks,
  );
});

test('all suppresses an owner title matching any standalone task regardless of board order', () => {
  const build = { title: 'Build', members: [], updatedAt: 14 };
  const docs = { title: 'Build docs', members: [], updatedAt: 13 };
  const titles = recallMatches({ titles: [conversation], passages: [] }, 'all');
  for (const items of [
    [build, docs],
    [docs, build],
  ]) {
    for (const recent of [true, false]) {
      const tasks = taskMatches(
        { rootId: 'desk', sessionId: conversation.id, items },
        recent ? null : ['build'],
        recent,
        () => true,
      );
      assert.deepEqual(
        mergeMatches('desk', tasks, titles, recent).map(searchSubject),
        recent ? [build, docs] : items,
      );
    }
  }
});
