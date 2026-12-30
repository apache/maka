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
import type { HistoryRow } from '../app/state/chat';
import {
  firstVisibleReplyKey,
  outlineBodyKey,
  outlineTurnIndex,
} from '../app/screens/chats/readingDrag.ts';
import {
  groupHistoryTurns,
  workerReceipt,
  detailsKey,
  detailsVisible,
  messageDetails,
} from '../app/state/historyTurns.ts';

function row(key: string, turnId: string, role = 'assistant', sourceCitation = false): HistoryRow {
  const first = {
    role,
    turnId,
    position: { kind: 'live' },
    sourceCitation,
    timestamp: sourceCitation ? 99 : 42,
    timing: {
      startedAt: 100,
      finished: { at: 90 },
      executorUsage: { durationMs: 600, tokens: { output_tokens: 14 } },
      promptCache: { inputTokens: 8, readTokens: 2 },
    },
  };
  return { key, first, last: first, text: key } as unknown as HistoryRow;
}

test('a steer moves turn totals to the last reply without clearing unrelated turns', () => {
  const [previous, before, , after] = groupHistoryTurns([
    row('previous', '1'),
    row('before', '2'),
    row('steer', '2', 'user'),
    row('after', '2'),
  ]);
  assert.equal(messageDetails(previous).elapsed, 600);
  assert.equal(messageDetails(before).usage, undefined);
  assert.equal(messageDetails(before).elapsed, undefined);
  assert.equal(messageDetails(after).usage?.output_tokens, 14);
});

test('final prose before a citation opens the turn caption with executor duration on clock skew', () => {
  const early = row('early', '1'),
    final = row('reply', '1');
  const [turn] = groupHistoryTurns([early, final, row('source', '1', 'assistant', true)]);
  const override = detailsKey(turn, final);
  assert.equal(detailsVisible(false, override, turn.key), true);
  assert.equal(detailsVisible(true, override, turn.key), false);
  assert.equal(detailsVisible(true, override, detailsKey(turn, early)), true);
  assert.equal(messageDetails(turn, early).usage, undefined);
  const details = messageDetails(turn);
  assert.equal(details.timestamp, 42);
  assert.equal(details.elapsed, 600);
  assert.equal(details.usage?.output_tokens, 14);
  assert.equal(details.rate, 0.25);
});

test('folded work on a prompt keeps a subsequent failure out of the reply text', () => {
  const prompt = row('prompt', '1', 'user');
  Object.assign(prompt.first, { foldedWork: {} });
  const failure = row('failed', '1', 'failure');
  const turns = groupHistoryTurns([prompt, failure]);
  assert.equal(turns.length, 2);
  assert.equal(turns[1].folded, prompt.first);
  assert.deepEqual(turns[1].failures, [failure]);
  assert.deepEqual(turns[1].bodies, []);
});

test('Baka publications follow the last live segment once, without moving reply details', () => {
  const imported = row('imported', '1');
  Object.assign(imported.first, {
    position: { kind: 'imported' },
    importedTurn: '1',
  });
  const turns = groupHistoryTurns(
    [row('before', '1'), row('steer', '1', 'user'), row('after', '1'), imported],
    new Map([
      [
        '1',
        [
          {
            key: 'baka/7/3',
            part: 'baka/3',
            text: 'Published',
            workerTitle: 'Build',
            replyToMessageId: 'request-1',
          },
        ],
      ],
    ]),
  );
  assert.deepEqual(
    turns.map(({ key }) => key),
    ['before', 'steer', 'after', 'baka/7/3', 'imported'],
  );
  assert.equal(messageDetails(turns[2]).usage?.output_tokens, 14);
  assert.equal(turns[3].baka?.text, 'Published');
  assert.equal(turns[3].baka?.replyToMessageId, 'request-1');
});

test('expanded work links to the reporting session without leaking envelope or artifact paths', () => {
  const notice = row('notice', '1', 'user');
  const path = 'maka://session/child/attachments/shot';
  const runtime = 'maka://runtime/attachments/preview';
  const local = 'attachment:notes';
  notice.text = `SessionRead(...)

<worker_result>
See [report](${path}), ![preview](${runtime}) and [notes](${local})
</worker_result>

<worker_artifacts>
- shot (image/png, 10 bytes): ${path}
</worker_artifacts>`;
  assert.equal(workerReceipt(notice), undefined);
  Object.assign(notice.first, {
    origin: { kind: 'session_completion', sessionId: 'child', messageId: 'm' },
  });
  assert.deepEqual(workerReceipt(notice), {
    sessionId: 'child',
    excerpt: 'See report, preview and notes',
  });
  notice.text += `\n\n<failure_reason>\nDisconnected\n${path}\n${runtime}\n${local}\n</failure_reason>`;
  assert.equal(workerReceipt(notice)?.excerpt, 'Disconnected');
  notice.text = 'SessionRead(...)';
  assert.equal(workerReceipt(notice)?.excerpt, undefined);
});

test('a reply with two headings and a trailing citation resolves its body and turn', () => {
  const body = row('reply', '1');
  body.text = '# First\n\nText [link](https://example.org)\n\n## Second\n\nMore text';
  const original = body.text;
  const citation = row('source', '1', 'assistant', true);
  const turns = groupHistoryTurns([body, citation]);
  const top = firstVisibleReplyKey(turns, [0, 0]);
  assert.equal(top, 'source');
  assert.equal(outlineBodyKey(turns[0], top), 'reply');
  assert.equal(outlineTurnIndex(turns, top!), 0);
  assert.equal(outlineBodyKey(turns[0], 'another-turn'), undefined);
  assert.equal(outlineTurnIndex(turns, 'reply'), -1);
  assert.equal(body.text, original);
  const multiple = groupHistoryTurns([body, row('extra', '1'), citation])[0];
  assert.equal(outlineBodyKey(multiple, multiple.key), undefined);
});
