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
import { roomAddress, roomDeliveryNotices, roomText } from '../app/state/roomDraft.ts';

test('a reply wakes its sender once alongside inline recipients, ignoring quotes and the Room itself', () => {
  const remote = 'maka://root/' + 'a'.repeat(64) + '/session/visitor';
  const reply = { id: 'original', sender: remote, preview: 'Question' };
  const text =
    '> [@quoted](maka://session/quoted)\n[@one](maka://session/one) [@self](maka://session/room)';
  assert.deepEqual(roomAddress('room', text, reply), {
    mentions: ['one', remote],
    replyTo: 'original',
  });
  assert.deepEqual(roomAddress('room', text + ' ' + formatInlineMention(remote, 'Guest'), reply), {
    mentions: ['one', remote],
    replyTo: 'original',
  });
  assert.deepEqual(roomAddress('room', text), { mentions: ['one'], replyTo: null });
});

test('a selected name with Markdown delimiters stays readable without changing its destination', () => {
  const text = 'First line\n' + formatInlineMention('one', 'A [B]') + '你好';
  assert.equal(roomText(text), 'First line\n@A [B] 你好');
  assert.deepEqual(roomAddress('room', text), { mentions: ['one'], replyTo: null });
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
