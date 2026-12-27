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
import { userMessagePreview } from '../../../../plugins/shared/userMessagePreview.ts';
import { roomAddress } from '../app/state/roomDraft.ts';
import {
  editMentionText,
  mentionContent,
  replaceMentionText,
  sessionMentions,
} from '../app/state/sessionMentions.ts';

const target = 'maka://root/' + 'a'.repeat(64) + '/session/shared';
const remote = formatInlineMention(target, 'Mac · A [B]');
const local = formatInlineMention('shared', 'A [B]');

test('same session ID on different computers stays distinct in draft, bubble and delivery', () => {
  const source = replaceMentionText(sessionMentions(local + '@Mac'), { start: 7, end: 11 }, remote);
  assert.equal(source, local + remote);
  const draft = sessionMentions(source);
  assert.equal(draft.text, '@A [B] @Mac · A [B] ');
  assert.deepEqual(
    mentionContent(draft)
      .filter((part) => part.type === 'link')
      .map((part) => part.url),
    ['maka://session/shared', target],
  );
  assert.deepEqual(roomAddress('room', source, undefined, []).mentions, ['shared', target]);
  assert.equal(userMessagePreview(source, true), null);
  assert.ok(userMessagePreview(source + '字'.repeat(100), true)?.startsWith(draft.text));
});

test('editing before a reference keeps its destination; changing its label drops the destination', () => {
  const draft = sessionMentions(remote + local);
  assert.equal(
    editMentionText(draft, '🙂 ' + draft.text, { start: 0, end: 0 }),
    '🙂 ' + remote + local,
  );
  const edited = editMentionText(draft, draft.text.replace('Mac', 'Max'), { start: 3, end: 4 });
  assert.equal(edited, '@Max · A [B] ' + local);
  assert.deepEqual(roomAddress('room', edited, undefined, []).mentions, ['shared']);
  assert.equal(
    editMentionText(draft, draft.text + 'ok', { start: draft.text.length, end: draft.text.length }),
    remote + local + 'ok',
  );
});

test('room references stay links without addressing a local agent', () => {
  const room = formatInlineMention(target, 'Mac · Design', 'room');
  assert.equal(sessionMentions(room).text, '#Mac · Design ');
  assert.deepEqual(roomAddress('room', room, undefined, []).mentions, []);
});
