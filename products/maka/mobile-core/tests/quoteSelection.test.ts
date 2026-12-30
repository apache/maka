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
  exceedsQuoteLimit,
  foldedReplySegment,
  lastAnchoredRow,
  replyQuoteRows,
  sentQuoteSource,
  uniqueQuoteSource,
} from '../app/screens/chats/quoteSelection.ts';
import { earlierPages, joinHistory } from '../app/state/earlierPages.ts';
import type { AgentHistoryChunk } from '../app/bridge';
import type { HistoryRow } from '../app/state/chat';

const row = (key: string, role: 'user' | 'assistant', text: string): HistoryRow =>
  ({ key, text, first: { role, field: 'body' } }) as HistoryRow;
const field = (row: HistoryRow) => row.key;

test('a folded reply only includes the selected side of a steer', () => {
  const before = row('before', 'assistant', 'old prose');
  const steer = row('steer', 'user', 'change direction');
  const after = row('after', 'assistant', 'new answer');
  const history = [before, steer, after];
  assert.deepEqual(foldedReplySegment(history, [after], field), [after]);
  assert.deepEqual(foldedReplySegment(history, [before], field), [before]);
  assert.equal(foldedReplySegment(history, [row('missing', 'assistant', 'x')], field), undefined);
});

test('quote budget counts only distinct trimmed additions', () => {
  const quote = (sourceKey: string, text: string) => ({ sourceKey, reference: { text } });
  const existing = [quote('one', 'text')];
  assert.equal(
    exceedsQuoteLimit(existing, [quote('one', ' text '), quote('two', 'new')], 2),
    false,
  );
  assert.equal(
    exceedsQuoteLimit(existing, [quote('two', 'new'), quote('three', 'other')], 2),
    true,
  );
  assert.equal(exceedsQuoteLimit(existing, [quote('one', 'text')], 1), false);
});

test('multi-reply quotes keep prose in order while side questions use the last anchored row', () => {
  const reply = (key: string, sequence: number, finalOutput: boolean) => {
    const body = row(key, 'assistant', key);
    body.first.position = { kind: 'live', sequence, itemIndex: 0, fact: key };
    body.first.finalOutput = finalOutput;
    return body;
  };
  const first = reply('first', 1, true);
  const citation = reply('source', 2, true);
  citation.first.sourceCitation = true;
  const last = reply('last', 3, true);
  const live = reply('commentary', 4, false);
  const bodies = [first, citation, last, live];

  assert.deepEqual(replyQuoteRows(bodies, undefined, field), [first, last, live]);
  assert.equal(lastAnchoredRow(bodies), last);
  assert.equal(lastAnchoredRow([citation, live]), undefined);
  assert.equal(replyQuoteRows([first], bodies, field), undefined);
});

test('sent quotes seek the original body, not a fragment, duplicate excerpt or sibling in its turn', () => {
  const quote = { text: 'repeat', truncated: false, sourceMessageId: 'm', sourceTurnId: 't' };
  const source = sentQuoteSource(quote, 'chat');
  assert.ok(source);
  const prompt = { ...row('m', 'user', 'repeat').first, messageId: 'm', turnId: 't', offset: 0 };
  const reply = { ...prompt, role: 'assistant' as const, messageId: 'reply' };
  assert.equal(source(prompt), true);
  assert.equal(source(reply), false);
  assert.equal(source({ ...prompt, turnId: 'other' }), false);
  assert.equal(source({ ...prompt, offset: 42 }), false);
  const combined = sentQuoteSource({ ...quote, sourceMessageId: undefined }, 'chat');
  assert.ok(combined);
  assert.equal(combined(prompt), false);
  assert.equal(combined({ ...reply, field: 'thinking' }), false);
  assert.equal(combined(reply), true);
});

test('foreign or unaddressed quotes cannot initiate a local history seek', () => {
  const preview = { text: 'same', truncated: false };
  assert.equal(sentQuoteSource(preview, 'chat'), undefined);
  const quote = { ...preview, sourceSessionId: 'elsewhere', sourceMessageId: 'm' };
  assert.equal(sentQuoteSource(quote, 'chat'), undefined);
  assert.ok(sentQuoteSource(quote, 'elsewhere'));
});

test('quote seek keeps duplicate excerpts in order and stops at the original page', () => {
  const quote = { text: 'Hello', sourceMessageId: 'original', truncated: false };
  const cursor = (sequence: number) => ({
    position: { kind: 'live' as const, sequence, itemIndex: 0, fact: 'message' },
    offset: 0,
  });
  const message = (messageId: string, sequence: number): AgentHistoryChunk => ({
    role: 'user',
    field: 'body',
    importedTurn: null,
    tool: null,
    totalBytes: 5,
    ...cursor(sequence),
    order: { path: [sequence], itemIndex: 0 },
    messageId,
    text: quote.text,
  });
  const tail = { ...message('new', 4), quotes: [quote] };
  const source = sentQuoteSource(tail.quotes[0], 'test-session');
  assert.ok(source);
  const seek = earlierPages(tail, cursor(3), (page) => page.some(source));
  assert.deepEqual(seek.next(), { done: false, value: cursor(3) });
  assert.deepEqual(seek.next({ chunks: [message('other', 3)], before: cursor(2) }), {
    done: false,
    value: cursor(2),
  });
  const result = seek.next({ chunks: [message('original', 2)], before: cursor(1) });
  assert.ok(result.done);
  assert.deepEqual(result.value.before, cursor(1));
  assert.deepEqual(
    joinHistory(result.value.chunks, [tail]).map((chunk) => chunk.messageId),
    ['original', 'other', 'new'],
  );
});

test('a history quote never jumps to an ambiguous or incomplete source body', () => {
  const quote = { text: 'same', truncated: false, sourceMessageId: 'original', sourceTurnId: 't' };
  const source = sentQuoteSource(quote, 'chat')!;
  const body = (key: string, messageId: string, totalBytes = 4) => {
    const chunk = {
      role: 'assistant',
      field: 'body',
      messageId,
      turnId: 't',
      offset: 0,
      text: 'same',
      totalBytes,
    } as AgentHistoryChunk;
    return { key, text: chunk.text, first: chunk, last: chunk } as HistoryRow;
  };
  const original = body('original', 'original');
  const other = body('other', 'other');
  const turns = [{ bodies: [other] }, { bodies: [original] }];
  assert.equal(uniqueQuoteSource(turns, source), 1);
  assert.equal(
    uniqueQuoteSource([{ bodies: [body('partial', 'original', 8)] }], source),
    undefined,
  );
  assert.equal(
    uniqueQuoteSource([...turns, { bodies: [body('duplicate', 'original')] }], source),
    undefined,
  );
  assert.equal(uniqueQuoteSource([{ bodies: [other] }], source), undefined);
});
