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
  bakaReplyHeaders,
  bakaTurnReply,
  canReplyToBakaMessage,
  createBakaTranscriptCore,
  isVisibleBakaMessage,
  nextWorkerReply,
  nextBakaReadTarget,
  shouldAcknowledgeBakaReply,
  replyToBakaMessage,
} from '../app/bakaTranscriptCore.ts';
import { exportMessageFromBakaMessage } from '../app/messageExport.ts';
import { isBakaMessageExportable, recentBakaReply } from '../app/messageExportSelectionCore.ts';

const card = {
  sequence: 1,
  messageId: 'm1',
  turnId: 'turn',
  index: 0,
  at: 1000,
  text: '',
  handoff: { sessionId: 'review', title: 'Review changes', summary: 'Check the patch' },
};
const mixed = {
  ...card,
  sequence: 2,
  messageId: 'm2',
  at: 2000,
  text: 'See **results**.',
  handoff: { sessionId: 'runs', title: 'Tests' },
};

test('backfilling an earlier card moves the group header without replacing the latest reply', async (t) => {
  const transcript = createBakaTranscriptCore(
    {
      async query(_endpoint, _method, input) {
        const head = { sessionId: 'current', isBaka: true, through: 2 };
        if (input.tail) return { ...head, messages: [mixed], nextBefore: 2 };
        return { ...head, messages: input.before === 2 ? [card] : [] };
      },
    },
    'previous',
    () => {},
  );
  t.after(transcript.close);
  await transcript.started;
  const headerTimes = () => {
    const messages = transcript.forTurn('turn');
    const headers = bakaReplyHeaders(messages);
    return messages.filter((message) => headers.has(message.sequence)).map((message) => message.at);
  };
  assert.deepEqual(headerTimes(), [2000]);
  assert.equal(await transcript.loadOlder(), true);
  assert.deepEqual(
    transcript.forTurn('turn').map((message) => message.handoff.sessionId),
    ['review', 'runs'],
  );
  assert.deepEqual(headerTimes(), [1000]);
  assert.equal(transcript.latest().text, 'See **results**.');
  assert.equal(transcript.hasMoreBefore(), false);
});

test('card previews and replies use the title or summary without exposing the session id', () => {
  assert.equal(bakaTurnReply([card]), 'Review changes');
  assert.equal(replyToBakaMessage(card, 'source', 'Baka', 3000).text, 'Review changes');
  const summary = { ...card, handoff: { ...card.handoff, title: null } };
  assert.equal(bakaTurnReply([summary]), 'Check the patch');
  assert.equal(canReplyToBakaMessage(summary), true);
  const bare = { ...card, handoff: { sessionId: 'review' } };
  assert.equal(isVisibleBakaMessage(bare), true);
  assert.equal(canReplyToBakaMessage(bare), false);
  assert.equal(replyToBakaMessage(bare, 'source', 'Baka', 3000), null);
  assert.equal(isVisibleBakaMessage({ ...card, handoff: null }), false);
});

test('handoff cards leave the copyable reply order and exported Markdown intact', () => {
  assert.equal(isBakaMessageExportable(card), false);
  assert.equal(recentBakaReply(1)([mixed, { ...card, sequence: 3 }]).messageId, 'm2');
  assert.equal(bakaTurnReply([mixed]), 'See **results**.');
  assert.equal(exportMessageFromBakaMessage(mixed).markdown, 'See **results**.');
});

test('worker headings are keyed by root, session, and run, even for the same task title', () => {
  const message = { ...mixed, handoff: undefined };
  const worker = { title: 'Build', rootId: 'a', sessionId: 'job', runId: '1' };
  const messages = [
    { ...message, sequence: 1 },
    { ...message, sequence: 2, workerResult: worker },
    { ...message, sequence: 3, text: '' },
    { ...message, sequence: 4, workerResult: worker },
    { ...message, sequence: 5, workerResult: { ...worker, rootId: 'b' } },
    { ...message, sequence: 6, workerResult: { ...worker, rootId: 'b', runId: '2' } },
    {
      ...message,
      sequence: 7,
      workerResult: { ...worker, rootId: 'b', runId: '2', sessionId: 'other' },
    },
    { ...message, sequence: 8 },
  ];
  assert.deepEqual([...bakaReplyHeaders(messages).keys()], [1, 2, 5, 6, 7, 8]);
  const quote = replyToBakaMessage(messages[1], 'chat', 'Baka', 1);
  assert.equal(quote.label, 'Build');
  assert.equal(quote.sourceMessageId, 'baka/2');
  assert.equal(quote.source.sessionId, 'chat');
});

test('a later visible turn cannot mark an unseen worker result in an earlier turn read', () => {
  const delayed = { ...mixed, turnId: 'early', sequence: 4, workerResult: { title: 'Build' } };
  const later = { ...mixed, turnId: 'later', sequence: 5 };
  const turns = new Map([
    ['later', [later]],
    ['early', [delayed]],
  ]);
  assert.equal(nextWorkerReply(turns, 3), delayed);
  assert.equal(nextWorkerReply(turns, 4), undefined);
  const input = {
    latest: delayed,
    reading: 'chat',
    displayKeys: ['baka/early', 'baka/later'],
    ready: true,
    outboxReady: true,
    visibleRows: new Set(['baka/later']),
  };
  assert.equal(shouldAcknowledgeBakaReply(input), false);
  input.visibleRows.add('baka/early');
  assert.equal(shouldAcknowledgeBakaReply(input), false);
  assert.equal(shouldAcknowledgeBakaReply({ ...input, workerVisible: true }), true);
});

test('reading a delayed worker reply cannot skip a preceding unread reply in a later turn', () => {
  const before = { ...mixed, turnId: 'b', sequence: 2 };
  const worker = { ...mixed, turnId: 'a', sequence: 3, workerResult: { title: 'Build' } };
  const tail = { ...mixed, turnId: 'c', sequence: 4 };
  const turns = new Map([
    ['a', [worker]],
    ['b', [before]],
    ['c', [tail]],
  ]);
  const target = nextBakaReadTarget(turns, 1, nextWorkerReply(turns, 1), tail);
  assert.equal(target, before);
  assert.equal(
    shouldAcknowledgeBakaReply({
      latest: target,
      displayKeys: ['baka/a', 'baka/b', 'baka/c'],
      visibleRows: new Set(['baka/a']),
      reading: 'chat',
      ready: true,
      outboxReady: true,
      workerVisible: true,
    }),
    false,
  );
  assert.equal(nextBakaReadTarget(turns, 2, nextWorkerReply(turns, 2), tail), worker);
  assert.equal(nextBakaReadTarget(turns, 3, nextWorkerReply(turns, 3), tail), tail);
});

test('an unloaded worker before the last 100 messages blocks speculative tail reads', () => {
  const tail = Array.from({ length: 100 }, (_, i) => ({
    ...mixed,
    sequence: i + 2,
    turnId: 'new',
  }));
  const turns = new Map([['new', tail]]);
  const target = (read, first) =>
    nextBakaReadTarget(turns, read, nextWorkerReply(turns, read), tail.at(-1), first);
  assert.equal(target(0, 1), null);
  const worker = { ...mixed, sequence: 1, turnId: 'old', workerResult: { title: 'Build' } };
  turns.set('old', [worker]);
  assert.equal(target(0, 1), worker);
  assert.equal(target(1, 1), null);
  assert.equal(target(1, undefined), tail.at(-1));
});

test('a sparse worker cannot acknowledge a regular reply before the loaded tail', () => {
  const worker = { ...mixed, sequence: 2, turnId: 'old', workerResult: { title: 'Build' } };
  const tail = Array.from({ length: 100 }, (_, i) => ({
    ...mixed,
    sequence: i + 6,
    turnId: 'new',
  }));
  const turns = new Map([
    ['old', [worker]],
    ['new', tail],
  ]);
  assert.equal(nextBakaReadTarget(turns, 0, worker, tail.at(-1), 2), null);
  assert.equal(nextBakaReadTarget(turns, 0, worker, tail.at(-1), 2, 6), null);
  assert.equal(nextBakaReadTarget(turns, 1, worker, tail.at(-1), 2, 6), worker);
  const before = { ...mixed, sequence: 1, turnId: 'before' };
  turns.set('before', [before]);
  assert.equal(nextBakaReadTarget(turns, 0, worker, tail.at(-1), 2, 1), before);
});

test('a read from another device advances the open worker jump and ACK together', async (t) => {
  const messages = [1, 2].map((sequence) => ({
    ...mixed,
    sequence,
    messageId: 'm' + sequence,
    turnId: 'turn' + sequence,
    workerResult: { title: 'Build' },
  }));
  let head = {
    sessionId: 'baka',
    isBaka: true,
    through: 2,
    readThrough: 0,
    firstUnreadWorkerSequence: 1,
  };
  let notify;
  const transcript = createBakaTranscriptCore(
    {
      async query(_endpoint, _method, input) {
        return { ...head, messages: input.tail ? messages : [] };
      },
      async subscribe() {
        return {
          next: () =>
            new Promise((resolve) => {
              notify = resolve;
            }),
          async close() {
            notify?.(null);
          },
        };
      },
    },
    'baka',
    () => {},
  );
  t.after(transcript.close);
  await transcript.started;
  await new Promise(setImmediate);
  const targets = () => {
    const turns = transcript.turns();
    const read = transcript.readThrough();
    const worker = nextWorkerReply(turns, read);
    const ack = nextBakaReadTarget(
      turns,
      read,
      worker,
      transcript.latest(),
      transcript.firstUnreadWorker(),
      transcript.continuousFrom(),
    );
    return [read, worker?.sequence, ack && ack.sequence > read ? ack.sequence : undefined];
  };
  const publish = async (readThrough, firstUnreadWorkerSequence) => {
    head = { ...head, readThrough, firstUnreadWorkerSequence };
    notify(head);
    await new Promise(setImmediate);
  };
  assert.deepEqual(targets(), [0, 1, 1]);
  await publish(1, 2);
  assert.deepEqual(targets(), [1, 2, 2]);
  await publish(0, 1);
  assert.deepEqual(targets(), [1, 2, 2]);
  await publish(2, null);
  assert.deepEqual(targets(), [2, undefined, undefined]);
});

test('tail hydration reads just the missing worker without moving the previous page cursor', async (t) => {
  const worker = { ...mixed, sequence: 1, turnId: 'old', workerResult: { title: 'Build' } };
  const tail = Array.from({ length: 100 }, (_, i) => ({
    ...mixed,
    sequence: i + 2,
    turnId: 'new',
  }));
  const reads = [];
  const transcript = createBakaTranscriptCore(
    {
      async query(_endpoint, _method, input) {
        const head = {
          sessionId: 'current',
          isBaka: true,
          through: 101,
          firstUnreadWorkerSequence: 1,
        };
        if (input.tail) return { ...head, messages: tail, nextBefore: 2 };
        if (input.limit === 0) return { ...head, messages: [] };
        reads.push(input);
        return { ...head, messages: [worker] };
      },
    },
    'previous',
    () => {},
  );
  t.after(transcript.close);
  await transcript.started;
  assert.equal(transcript.latest().sequence, 101);
  assert.deepEqual(transcript.forTurn('old'), [worker]);
  assert.deepEqual(reads, [{ sessionId: 'previous', after: 0, limit: 1 }]);
  assert.equal(transcript.hasMoreBefore(), true);
  await transcript.loadOlder();
  assert.equal(reads[1].before, 2);
  assert.deepEqual(transcript.forTurn('old'), [worker]);
});
