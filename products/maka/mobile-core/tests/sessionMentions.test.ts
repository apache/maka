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
  completionToken,
  referenceEdit,
} from '../../../../plugins/agent/composer/ui/composerCompletionSyntax.ts';
import {
  promptHistoryDirections,
  stepPromptHistory,
  touchPromptHistoryCursor,
} from '../../workbench/app/promptHistory.ts';
import { formatInlineMention, roomMentionAt } from '../../workbench/app/roomMessage.ts';
import { userMessagePreview } from '../../../../plugins/shared/userMessagePreview.ts';
import { roomAddress } from '../app/state/roomDraft.ts';
import {
  draftCompletion,
  editMentionText,
  insertMentionText,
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

const studio = formatInlineMention('shared', '发布');
const air = formatInlineMention(target, 'Air · 发布');
const caret = (start: number) => ({ start, end: start });

test('removing the space between mentions does not reopen either linked label for completion', () => {
  const pair = sessionMentions(studio + air);
  const joined = editMentionText(pair, '@发布@Air · 发布 ', caret(3));
  assert.equal(joined, studio.trimEnd() + air);
  const draft = sessionMentions(joined);
  for (const at of [3, 4]) {
    assert.equal(draftCompletion(draft, caret(at), completionToken), null);
    assert.equal(draftCompletion(draft, caret(at), roomMentionAt), null);
  }
});

test('composing and committing text between mentions keeps both destinations and closes suggestions', () => {
  let source = studio.trimEnd() + air;
  for (const input of ['he', 'h', 'he', '和']) {
    source = editMentionText(
      sessionMentions(source),
      '@发布' + input + '@Air · 发布 ',
      caret(3 + input.length),
    );
    assert.equal(source, studio.trimEnd() + input + air);
  }
  assert.equal(draftCompletion(sessionMentions(source), caret(4), completionToken), null);
});

test('completing an edited name at the cursor leaves the adjacent remote mention intact', () => {
  const pair = sessionMentions(studio.trimEnd() + air);
  const draft = sessionMentions(editMentionText(pair, '@发@Air · 发布 ', caret(2)));
  const token = draftCompletion(draft, caret(2), completionToken);
  assert.equal(token?.query, '发');
  const edit = referenceEdit(draft.text, caret(2), token, studio.trimEnd());
  const source = replaceMentionText(draft, edit, edit.text);
  assert.equal(source, studio + air);
  assert.deepEqual(roomAddress('room', source, undefined, []).mentions, ['shared', target]);
});

test('choosing a session with the exact typed label commits its URL without a native change', () => {
  let source = '@Design please';
  const draft = sessionMentions(source);
  const range = caret('@Design'.length);
  const token = draftCompletion(draft, range, completionToken);
  const design = formatInlineMention('design', 'Design');
  const edit = referenceEdit(draft.text, range, token, design.trimEnd());
  const pending = insertMentionText(draft, edit, edit.text, (value) => (source = value));
  assert.equal(source, design + 'please');
  assert.equal(pending, undefined);
});

test('history switches destinations even when the visible prompt stays the same', () => {
  const entries = [
    formatInlineMention(target, 'Design') + 'ping',
    formatInlineMention('shared', 'Design') + 'ping',
  ];
  const latest = stepPromptHistory(entries, null, '', -1)!;
  let source = latest.text;
  const older = stepPromptHistory(entries, latest.cursor, source, -1)!;
  const draft = sessionMentions(source);
  insertMentionText(
    draft,
    { start: 0, end: draft.text.length },
    older.text,
    (value) => (source = value),
  );
  assert.deepEqual(roomAddress('room', source, undefined, []).mentions, [target]);
  assert.equal(stepPromptHistory(entries, older.cursor, source, 1)?.text, latest.text);
});

test('history keys use visible lines after moving the caret in a recalled prompt', () => {
  const entries = [remote + 'ping\nline two'];
  const { cursor, text } = stepPromptHistory(entries, null, '', -1)!;
  const visible = sessionMentions(text).text;
  const end = caret(visible.length);
  const initial = touchPromptHistoryCursor(cursor, text, end, visible);
  assert.deepEqual(promptHistoryDirections(entries, initial, text, end, visible), {
    up: true,
    down: true,
  });
  const moved = touchPromptHistoryCursor(initial, text, caret(2), visible);
  assert.deepEqual(promptHistoryDirections(entries, moved, text, caret(2), visible), {
    up: true,
    down: false,
  });
  assert.deepEqual(promptHistoryDirections(entries, moved, text, end, visible), {
    up: false,
    down: true,
  });
});

test('room references stay links without addressing a local agent', () => {
  const room = formatInlineMention(target, 'Mac · Design', 'room');
  assert.equal(sessionMentions(room).text, '#Mac · Design ');
  assert.deepEqual(roomAddress('room', room, undefined, []).mentions, []);
});
