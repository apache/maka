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
import { canThumbnail } from '../app/state/documentPreview.ts';
import {
  bakaBefore,
  bakaRows,
  publicationAttachments,
  insertWorkerReply,
  missingWorkerSequence,
  pendingWorkerReply,
  prependBakaPage,
  retainedBakaPage,
  visibleBakaRead,
  watchBakaTail,
  type BakaWindow,
} from '../app/screens/chats/bakaTranscript.ts';

const head = { sessionId: 'baka', readThrough: 1, through: 3 };
const messages = [
  { sequence: 2, at: 120000, turnId: 'turn', text: 'First' },
  { sequence: 3, at: 180000, turnId: 'turn', text: 'Second' },
];

test('publications in one turn keep their individual recording times', () => {
  assert.deepEqual(
    bakaRows(7, messages)
      .get('turn')!
      .map((row) => row.at),
    [120000, 180000],
  );
});

test('a second publication in a visible turn needs its own visibility event', () => {
  const [first, second] = bakaRows(7, messages).get('turn')!;
  assert.equal(visibleBakaRead(7, 'baka', head, []), undefined);
  assert.equal(visibleBakaRead(7, 'baka', head, [first]), undefined);
  assert.equal(visibleBakaRead(7, 'baka', head, [second]), 3);
  assert.equal(visibleBakaRead(7, 'baka', { ...head, through: 4 }, [second]), undefined);
});

test('reconnect, replacement and the read receipt invalidate old visibility', () => {
  const visible = bakaRows(7, messages).get('turn')!;
  const reconnected = bakaRows(8, messages).get('turn')!;
  assert.notEqual(visible[0]!.part, visible[1]!.part);
  assert.equal(reconnected[0]!.part, visible[0]!.part);
  assert.equal(visibleBakaRead(8, 'baka', head, visible), undefined);
  assert.equal(visibleBakaRead(7, 'other', head, visible), undefined);
  assert.equal(visibleBakaRead(7, 'baka', { ...head, readThrough: 3 }, visible), undefined);
});

test('no phantom read row for empty or unanchored publications', () => {
  const rows = bakaRows(7, [
    { sequence: 1, at: 60000, turnId: null, text: 'No turn' },
    { sequence: 2, at: 120000, turnId: 'turn', text: ' ' },
    {
      sequence: 3,
      at: 180000,
      turnId: 'turn',
      text: '',
      attachments: [
        { id: 'a', name: 'report.pdf', kind: 'pdf', bytes: 42, mimeType: 'application/pdf' },
      ],
    },
  ]);
  assert.deepEqual(
    rows.get('turn')?.map(({ text }) => text),
    ['report.pdf'],
  );
});

function publications(first: number, last: number, through = last): BakaWindow {
  return {
    sessionId: 'baka',
    through,
    readThrough: 0,
    nextBefore: first === 1 ? null : first,
    messages: Array.from({ length: last - first + 1 }, (_, i) => {
      const sequence = first + i;
      return {
        sequence,
        turnId: 't' + sequence,
        messageId: 'm' + sequence,
        index: 0,
        text: 'message ' + sequence,
        at: sequence * 10,
      };
    }),
  };
}

const live = { kind: 'live' } as const;
const fullHistory = [{ position: live, timestamp: 10 }];

test('older history covers 250 publications in order, including a split turn at the boundary', () => {
  const tail = publications(151, 250);
  assert.equal(bakaBefore(tail, [{ position: live, timestamp: 1520 }]), undefined);
  assert.equal(bakaBefore(tail, [{ position: { kind: 'snapshot' }, timestamp: 1 }]), undefined);
  assert.equal(bakaBefore(tail, [{ position: live, turnId: 't151' }]), 151);
  const history = [{ position: live, timestamp: 1550, timing: { startedAt: 1510 } }];
  const expanded = prependBakaPage(tail, bakaBefore(tail, history)!, publications(51, 150, 250));
  assert.equal(bakaBefore(expanded, history), undefined);
  const earlier = [{ position: live, timestamp: 10 }, ...history];
  const all = prependBakaPage(expanded, bakaBefore(expanded, earlier)!, publications(1, 50, 250));
  assert.equal(bakaBefore(all, earlier), undefined);
  assert.deepEqual(all.messages, publications(1, 250).messages);
});

test('an older response merges against the live tail without moving the read cursor or row keys', () => {
  const tail = publications(101, 200);
  const anchor = bakaRows(4, tail.messages).get('t101')![0];
  const visible = bakaRows(4, tail.messages).get('t200')!;
  const refreshed = publications(102, 201);
  refreshed.readThrough = 200;
  const update = watchBakaTail(tail, refreshed, fullHistory);
  const merged = prependBakaPage(update, 101, publications(1, 100, 200));
  assert.deepEqual(merged.messages, publications(1, 201).messages);
  assert.equal(merged.readThrough, 200);
  const rows = bakaRows(4, merged.messages);
  assert.deepEqual(rows.get('t101'), [anchor]);
  assert.equal(visibleBakaRead(4, 'baka', merged, visible), undefined);
  assert.equal(visibleBakaRead(4, 'baka', merged, rows.get('t201')!), 201);
  assert.deepEqual(watchBakaTail(merged, refreshed, fullHistory), merged);
  assert.equal(watchBakaTail(merged, refreshed, [{ position: live, timestamp: 2000 }]), refreshed);
});

test('coalesced watches bridge gaps without removing the old anchor or duplicating overlap', () => {
  const tail = publications(51, 150);
  const jump = watchBakaTail(tail, publications(221, 320), fullHistory);
  assert.equal(jump.messages[0].sequence, 51);
  assert.equal(jump.nextBefore, 221);
  assert.equal(prependBakaPage(jump, 51, publications(1, 50)), jump);
  const bridged = prependBakaPage(jump, 221, publications(121, 220, 320));
  assert.deepEqual(bridged.messages, publications(51, 320).messages);
  const all = prependBakaPage(bridged, 121, publications(21, 120, 320));
  assert.deepEqual(all.messages, publications(21, 320).messages);
});

test('loaded Baka publications survive disconnect and only replacement clears them', () => {
  const loaded = { generation: 7, outbox: publications(1, 3) };
  assert.equal(retainedBakaPage(loaded, 'baka'), loaded);
  assert.deepEqual(
    bakaRows(loaded.generation, retainedBakaPage(loaded, 'baka')!.outbox.messages)
      .get('t3')
      ?.map(({ text }) => text),
    ['message 3'],
  );
  const replacement = {
    ...loaded,
    outbox: { ...loaded.outbox, sessionId: 'replacement' },
  };
  assert.equal(retainedBakaPage(replacement, 'baka'), undefined);
});

test('a sparse outbox follows the host cursor and rejects a stuck page or replaced Baka', () => {
  const latest = publications(301, 400);
  const sparse = prependBakaPage(latest, 301, publications(1, 12, 400));
  assert.equal(sparse.messages.length, 112);
  assert.equal(sparse.nextBefore, null);
  assert.throws(() => prependBakaPage(latest, 301, latest), /did not advance/);
  const replacement = { ...publications(1, 2), sessionId: 'replacement' };
  assert.equal(watchBakaTail(latest, replacement, fullHistory), replacement);
  assert.equal(prependBakaPage(latest, 301, replacement), latest);
});

test('late worker publications keep their title and exact text on the original turn', () => {
  const outbox = publications(1, 3);
  const result = {
    rootId: 'other',
    sessionId: 'job',
    runId: 'run',
    title: 'Tests',
    dispatchId: 'dispatch',
    row: { kind: 'live', sequence: 1, fact: 'fact', itemIndex: 0 },
    through: 2,
  } as const;
  const text = '   one\n    two';
  outbox.messages[1] = {
    ...outbox.messages[1]!,
    turnId: 't1',
    workerResult: result,
    replyToMessageId: 'request-1',
    text,
  };
  const rows = bakaRows(7, outbox.messages);
  const delivered = rows.get('t1')![1];
  assert.equal(delivered.workerTitle, 'Tests');
  assert.equal(delivered.replyToMessageId, 'request-1');
  assert.equal(delivered.text, text);
  assert.equal(pendingWorkerReply(7, outbox)?.workerKey, delivered.key);
  assert.equal(visibleBakaRead(7, 'baka', outbox, rows.get('t3')!), undefined);
  assert.equal(visibleBakaRead(7, 'baka', outbox, [delivered]), undefined);
  assert.equal(visibleBakaRead(7, 'baka', outbox, [rows.get('t1')![0]]), 1);
  assert.equal(visibleBakaRead(7, 'baka', { ...outbox, readThrough: 1 }, [delivered]), 2);
  assert.equal(visibleBakaRead(7, 'baka', { ...outbox, readThrough: 2 }, rows.get('t3')!), 3);
  const tail = { ...publications(2, 101), firstUnreadWorkerSequence: 1, readThrough: 0 };
  const bottom = bakaRows(7, tail.messages).get('t101')!;
  assert.equal(visibleBakaRead(7, 'baka', tail, bottom), undefined);
  assert.equal(missingWorkerSequence(tail), 1);
  const filled = insertWorkerReply(tail, { ...outbox.messages[0]!, workerResult: result });
  assert.equal(missingWorkerSequence(filled), undefined);
  assert.equal(filled.nextBefore, tail.nextBefore);
  assert.equal(visibleBakaRead(7, 'baka', filled, bottom), undefined);
  assert.equal(visibleBakaRead(7, 'baka', filled, [rows.get('t1')![0]]), 1);
  assert.equal(
    visibleBakaRead(
      7,
      'baka',
      { ...tail, readThrough: 1, firstUnreadWorkerSequence: null },
      bottom,
    ),
    101,
  );
  const sparse = insertWorkerReply(
    { ...publications(6, 105), firstUnreadWorkerSequence: 2 },
    outbox.messages[1]!,
  );
  assert.equal(visibleBakaRead(7, 'baka', sparse, [delivered]), undefined);
  assert.equal(visibleBakaRead(7, 'baka', { ...sparse, readThrough: 1 }, [delivered]), 2);
  const reordered = publications(1, 4);
  reordered.readThrough = 1;
  reordered.messages[2] = { ...reordered.messages[2]!, turnId: 't1', workerResult: result };
  const seen = bakaRows(7, reordered.messages);
  assert.equal(visibleBakaRead(7, 'baka', reordered, seen.get('t1')!), undefined);
  assert.equal(visibleBakaRead(7, 'baka', reordered, seen.get('t2')!), 2);
  assert.equal(visibleBakaRead(7, 'baka', { ...reordered, readThrough: 2 }, seen.get('t1')!), 3);
});

test('Baka preserves distinct artifacts even when their display names match', () => {
  const pdf = {
    id: 'a',
    name: 'report.pdf',
    kind: 'pdf',
    bytes: 42,
    mimeType: 'application/pdf',
  } as const;
  const items = [pdf, { ...pdf, id: 'b' }];
  const [filesOnly, captioned] = bakaRows(2, [
    { sequence: 1, at: 60000, turnId: 'turn', text: '', attachments: items },
    { sequence: 2, at: 120000, turnId: 'turn', text: 'Results', attachments: [pdf] },
  ]).get('turn')!;
  assert.deepEqual(filesOnly.files, { items, body: '' });
  assert.deepEqual(captioned.files, { items: [pdf], body: 'Results' });
  assert.equal(captioned.text, 'Results\nreport.pdf');
});

test('an isolated first unread worker is a lower bound until the gap is loaded', () => {
  const workerResult = {
    rootId: 'root',
    sessionId: 'job',
    runId: 'run',
    title: 'Tests',
    dispatchId: 'dispatch',
    row: { kind: 'live', sequence: 1, fact: 'fact', itemIndex: 0 },
    through: 2,
  } as const;
  const older = publications(1, 5, 105);
  const tail = publications(6, 105);
  for (const i of [1, 2, 3]) older.messages[i] = { ...older.messages[i]!, workerResult };
  tail.messages[99] = { ...tail.messages[99]!, workerResult };
  const sparse = insertWorkerReply(
    { ...tail, readThrough: 1, firstUnreadWorkerSequence: 2 },
    older.messages[1]!,
  );
  const pending = pendingWorkerReply(7, sparse)!;
  assert.equal(pending.count, 2);
  assert.equal(pending.partial, true);
  const merged = prependBakaPage(sparse, 6, older);
  const complete = pendingWorkerReply(7, merged)!;
  assert.equal(complete.count, 4);
  assert.equal(complete.partial, false);
  assert.equal(complete.workerKey, pending.workerKey);
});

test('only supported, bounded Baka images not already shown in this reply get thumbnails', () => {
  const image = {
    id: 'a',
    name: 'tool-result-image-0',
    kind: 'image',
    mimeType: 'image/png',
    bytes: 60224,
  } as const;
  const pdf = {
    id: 'b',
    name: 'picture.png',
    kind: 'pdf',
    mimeType: 'application/pdf',
    bytes: 42,
  } as const;
  const items = [image, pdf];
  const [row] = bakaRows(7, [{ ...messages[0], attachments: items }]).get('turn')!;
  assert.equal(row.files!.body, 'First');
  assert.deepEqual(publicationAttachments(row.files!.items, []).filter(canThumbnail), [image]);
  assert.deepEqual(
    publicationAttachments(items, [
      { kind: 'artifact', id: 'a', sessionId: 'other' },
      { kind: 'workspace', path: 'a' },
    ]),
    items,
  );
  assert.deepEqual(
    publicationAttachments(items, [
      { kind: 'artifact', id: 'a' },
      { kind: 'artifact', id: 'b' },
    ]),
    [pdf],
  );
  assert.equal(canThumbnail({ ...image, bytes: 0 }), false);
  assert.equal(canThumbnail({ ...image, bytes: 32 * 1024 * 1024 }), true);
  assert.equal(canThumbnail({ ...image, bytes: 32 * 1024 * 1024 + 1 }), false);
  assert.equal(canThumbnail({ ...image, mimeType: 'image/svg+xml' }), false);
});
