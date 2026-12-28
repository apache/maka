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
  attachmentReports,
  liveReplyTurnId,
  replyAttachment,
} from '../app/state/replyAttachment.ts';

function row(turnId: string, text: string, metadata = {}): HistoryRow {
  const first = { position: { kind: 'live' }, turnId, role: 'user', field: 'body', ...metadata };
  return { first, text } as HistoryRow;
}

test('relative reply images only follow a unique same-turn Host attribution', () => {
  const reply = row('now', '', { role: 'assistant' });
  const reports = attachmentReports([
    row('now', 'attachment:shot attachment:shared', {
      origin: { kind: 'session_completion', sessionId: 'a', messageId: 'm' },
    }),
    row('now', '', {
      foldedWork: {
        reportedWorker: 'a',
        reportedAttachments: [
          { attachmentId: 'screen', sessionId: 'b' },
          { attachmentId: 'shared', sessionId: 'b' },
        ],
      },
    }),
    row('old', 'attachment:shot attachment:old', {
      origin: { kind: 'baka_worker', sessionId: 'b' },
    }),
    row('now', 'attachment:shot attachment:fake'),
  ]);
  const resolve = (url: string) => replyAttachment(url, 'parent', reply.first, () => reports);
  assert.equal(resolve('maka://runtime/attachments/shot')?.sessionId, 'a');
  assert.equal(resolve('attachment:screen')?.sessionId, 'b');
  for (const id of ['old', 'shared', 'fake', 'sho']) {
    assert.deepEqual(resolve('attachment:' + id), { kind: 'artifact', id });
  }
  assert.equal(resolve('maka://session/b/attachments/shot')?.sessionId, 'b');
  assert.deepEqual(resolve('maka://session/parent/attachments/shot'), {
    kind: 'artifact',
    id: 'shot',
  });
  assert.equal(resolve('maka://session/b/attachments/../x'), undefined);
  assert.equal(resolve('maka://root/other/session/b/attachments/shot'), undefined);
  assert.equal(resolve('./dist/x.ipa'), undefined);
});

test('live preview reply images resolve cross-session attribution only for the matching active run', () => {
  const reports = attachmentReports([
    row('now', 'attachment:shot', {
      origin: { kind: 'session_completion', sessionId: 'a', messageId: 'm' },
    }),
    row('now', '', {
      foldedWork: {
        reportedWorker: 'a',
        reportedAttachments: [{ attachmentId: 'screen', sessionId: 'b' }],
      },
    }),
  ]);
  const activeTurn = liveReplyTurnId({ runId: 'r1', turnId: 'now' }, 'r1');
  assert.equal(activeTurn, 'now');
  assert.equal(liveReplyTurnId({ runId: 'r1', turnId: 'now' }, 'r2'), undefined);
  assert.equal(liveReplyTurnId(null, 'r1'), undefined);
  assert.equal(liveReplyTurnId({ runId: 'r1', turnId: 'now' }, null), undefined);

  assert.deepEqual(
    replyAttachment('attachment:shot', 'parent', activeTurn, () => reports),
    {
      kind: 'artifact',
      id: 'shot',
      sessionId: 'a',
    },
  );
  assert.deepEqual(
    replyAttachment('maka://runtime/attachments/shot', 'parent', activeTurn, () => reports),
    {
      kind: 'artifact',
      id: 'shot',
      sessionId: 'a',
    },
  );
  assert.deepEqual(
    replyAttachment('attachment:screen', 'parent', activeTurn, () => reports),
    {
      kind: 'artifact',
      id: 'screen',
      sessionId: 'b',
    },
  );
  assert.deepEqual(
    replyAttachment(
      'attachment:shot',
      'parent',
      liveReplyTurnId({ runId: 'r1', turnId: 'now' }, 'r2'),
      () => reports,
    ),
    {
      kind: 'artifact',
      id: 'shot',
    },
  );
  assert.deepEqual(
    replyAttachment(
      'attachment:shot',
      'parent',
      row('now', '', { position: { kind: 'imported', path: 'x', snapshot: '1' } }).first,
      () => reports,
    ),
    {
      kind: 'artifact',
      id: 'shot',
    },
  );
});
