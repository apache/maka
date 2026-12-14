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
import { formatInlineMention } from '../../workbench/app/roomMessage.ts';
import {
  historyRoomParticipants,
  mergeRoomParticipants,
  roomAddress,
  roomDeliveryNotices,
  roomText,
} from '../app/state/roomDraft.ts';

test('explicit recipients and active reply sender are included in the client address', () => {
  const remote = 'maka://root/' + 'a'.repeat(64) + '/session/visitor';
  const reply = { id: 'original', sender: remote, preview: 'Question' };
  const members = [{ sessionId: 'visitor', rootId: 'a'.repeat(64) }];
  const text =
    '> [@quoted](maka://session/quoted)\n[@one](maka://session/one) [@self](maka://session/room)';
  assert.deepEqual(roomAddress('room', text, reply, members), {
    mentions: ['one', remote],
    replyTo: 'original',
  });
  assert.deepEqual(
    roomAddress('room', text + ' ' + formatInlineMention(remote, 'Guest'), reply, members),
    {
      mentions: ['one', remote],
      replyTo: 'original',
    },
  );
  assert.deepEqual(roomAddress('room', text, undefined, []), { mentions: ['one'], replyTo: null });
});

test('a selected name with Markdown delimiters stays readable without changing its destination', () => {
  const text = 'First line\n' + formatInlineMention('one', 'A [B]') + '你好';
  assert.equal(roomText(text), 'First line\n@A [B] 你好');
  assert.deepEqual(roomAddress('room', text, undefined, []), { mentions: ['one'], replyTo: null });
});

test('a posted Room message reports only the rejected recipient alongside successful deliveries', () => {
  const target = 'maka://root/' + 'a'.repeat(64) + '/session/reviewer';
  const notices = roomDeliveryNotices([
    { kind: 'silent', sessionId: 'editor', messageId: 'accepted' },
    { kind: 'rejected', sessionId: target, reason: 'agent_model_unavailable' },
    { kind: 'rejected', sessionId: 'author', reason: 'agent_room_self_mention' },
  ]);
  assert.deepEqual(notices, [
    { kind: 'rejected', sessionId: target, reason: 'Reason model unavailable' },
  ]);
});

test('replying to a former member does not implicitly mention them', () => {
  const reply = { id: 'original', sender: 'former', preview: 'Question' };
  assert.deepEqual(roomAddress('room', 'hello', reply, []), {
    mentions: [],
    replyTo: 'original',
  });
  assert.deepEqual(roomAddress('room', '[@Former](maka://session/former)', reply, []), {
    mentions: ['former'],
    replyTo: 'original',
  });
});

test('history participants merge by full Room identity and newest data wins', () => {
  const former = { sessionId: 'one', title: 'Former' } as Parameters<
    typeof mergeRoomParticipants
  >[0][number];
  const updated = { ...former, title: 'Renamed' };
  const remote = { ...former, rootId: 'a'.repeat(64), title: 'Remote' };
  assert.deepEqual(mergeRoomParticipants([former, remote], [updated]), [updated, remote]);
});

test('page cache retains only historical senders and delivery recipients', () => {
  const member = (sessionId: string) =>
    ({ sessionId, title: sessionId }) as Parameters<typeof mergeRoomParticipants>[0][number];
  const sender = member('sender');
  const recipient = member('recipient');
  const unrelated = member('unrelated');
  const message = {
    author: { kind: 'session', execution: { sessionId: 'sender' } },
    deliveryStates: [{ kind: 'failed', sessionId: 'recipient' }],
  } as Parameters<typeof historyRoomParticipants>[0][number];
  assert.deepEqual(historyRoomParticipants([message], [sender, recipient, unrelated]), [
    sender,
    recipient,
  ]);
});
