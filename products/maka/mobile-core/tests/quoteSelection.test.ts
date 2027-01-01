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
  firstSideQuotes,
  passageRange,
  passageSources,
  quoteTurnIndex,
  quoteReturnKey,
  foldedReplySegment,
  lastAnchoredRow,
  replyQuoteRows,
  sentQuoteSource,
  rowAnchor,
  sideDraftAnchor,
} from '../app/screens/chats/quoteSelection.ts';
import { groupHistoryTurns } from '../app/state/historyTurns.ts';
import { localKey, visibleHistory } from '../app/state/offlineHistory.ts';
import { bakaRows } from '../app/screens/chats/bakaTranscript.ts';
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

test('history keeps message navigation but never highlights an ambiguous or incomplete source body', () => {
  const quote = {
    text: 'same',
    truncated: false,
    sourceMessageId: 'original',
    sourceTurnId: 'turn',
  };
  const matches = sentQuoteSource(quote, 'chat')!;
  const original = answer('original', 2);
  const other = answer('other', 1);
  const turns = [...groupHistoryTurns([other]), ...groupHistoryTurns([original])];
  assert.equal(quoteTurnIndex(turns, matches), 1);
  assert.equal(passageSources(turns, false)(quote, 'chat'), original.key);

  const partial = answer('original', 3);
  partial.last.totalBytes = 8;
  const clipped = groupHistoryTurns([partial]);
  assert.equal(quoteTurnIndex(clipped, matches), 0);
  assert.equal(passageSources(clipped, false)(quote, 'chat'), undefined);

  const duplicate = answer('original', 4);
  const repeated = [...turns, ...groupHistoryTurns([duplicate])];
  assert.equal(quoteTurnIndex(repeated, matches), 2);
  assert.equal(passageSources(repeated, false)(quote, 'chat'), undefined);
  const sameTurn = groupHistoryTurns([original, duplicate]);
  assert.equal(quoteTurnIndex(sameTurn, matches), 0);
  assert.equal(passageSources(sameTurn, false)(quote, 'chat'), undefined);

  const missing = groupHistoryTurns([other]);
  assert.equal(quoteTurnIndex(missing, matches), -1);
  assert.equal(passageSources(missing, false)(quote, 'chat'), undefined);
});

function answer(messageId: string, sequence: number): HistoryRow {
  const first: AgentHistoryChunk = {
    role: 'assistant',
    field: 'body',
    importedTurn: null,
    tool: null,
    finalOutput: true,
    messageId,
    turnId: 'turn',
    text: 'same',
    offset: 0,
    totalBytes: 4,
    position: { kind: 'live', sequence, itemIndex: 0, fact: 'message' },
    order: { path: [sequence], itemIndex: 0 },
  };
  return { key: 'row/' + sequence, first, last: first, text: first.text };
}

test('a quote reveals one exact rendered UTF-16 range or leaves repeated prose unmarked', () => {
  assert.deepEqual(passageRange('📝 用原文', '原文'), { start: 4, end: 6 });
  assert.equal(passageRange('same and same', 'same'), undefined);
  assert.equal(passageRange('aaaa', 'aaa'), undefined);
  assert.equal(passageRange('once', 'missing'), undefined);
  assert.equal(passageRange('repeat\nrepeat\nend', 'repeat\nend'), undefined);
  assert.equal(passageRange('ab ab ', ' ab '), undefined);
});

test('publication source survives reconnect and prepend without selecting another identical reply', () => {
  const quote = {
    text: 'same',
    sourceMessageId: 'baka/20',
    sourceTurnId: 'turn',
    truncated: false,
  };
  const message = (sequence: number) => ({ sequence, at: sequence, turnId: 'turn', text: 'same' });
  for (const generation of [7, 8]) {
    const rows = bakaRows(
      generation,
      generation === 7 ? [message(20), message(21)] : [message(19), message(20), message(21)],
    );
    const turns = groupHistoryTurns([answer('body', 3)], rows);
    const index = quoteTurnIndex(
      turns,
      (row) => row.turnId === quote.sourceTurnId,
      quote.sourceMessageId,
    );
    assert.equal(turns[index].key, 'baka/' + generation + '/20');
    assert.equal(
      quoteTurnIndex(turns, () => true, 'baka/22'),
      -1,
    );
    const resolve = passageSources(turns, false);
    assert.equal(resolve(quote, 'main'), 'baka/20');
    assert.equal(resolve({ ...quote, sourceMessageId: null }, 'main'), undefined);
    assert.equal(resolve({ ...quote, sourceSessionId: 'other' }, 'main'), undefined);
    assert.equal(resolve({ ...quote, sourceTurnId: 'other' }, 'main'), undefined);
    assert.equal(resolve({ ...quote, truncated: true }, 'main'), undefined);
  }
});

test('quote jumps use list coordinates and never target a cached preview', () => {
  const cached = { kind: 'local' as const, key: 'publication/20', message: { text: 'same' } };
  const source = answer('original', 3);
  const publications = bakaRows(7, [{ sequence: 20, at: 4, turnId: 'turn', text: 'same' }]);
  const live = groupHistoryTurns([source], publications);
  const matches = sentQuoteSource(
    { sourceMessageId: 'original', text: 'same', truncated: false },
    'main',
  )!;
  for (const prefix of [[], [cached]]) {
    const rows = [...prefix, ...live];
    assert.equal(rows[quoteTurnIndex(rows, matches)]?.key, source.key);
    assert.equal(rows[quoteTurnIndex(rows, () => true, 'baka/20')]?.key, 'baka/7/20');
  }
  assert.equal(quoteTurnIndex([cached], matches), -1);
  assert.equal(
    quoteTurnIndex([cached], () => true, 'baka/20'),
    -1,
  );
});

test('returning to a cached publication follows its sequence across paging and reconnect', () => {
  const messages = [20, 21].map((sequence) => ({
    sequence,
    at: sequence,
    turnId: 'turn',
    text: 'same',
  }));
  const live = (generation: number) =>
    groupHistoryTurns([answer('original', 3)], bakaRows(generation, messages));
  const cached = visibleHistory(live(7)).map((message) => ({
    kind: 'local' as const,
    key: localKey(message.order),
    message,
  }));
  const origin = quoteReturnKey(cached.at(-1)!);
  for (const generation of [7, 8]) {
    const rows = live(generation);
    assert.deepEqual(
      rows.filter((row) => quoteReturnKey(row) === origin).map((row) => row.key),
      ['baka/' + generation + '/21'],
    );
  }
});

test('turn-only history still jumps even when the quoted passage cannot be attributed', () => {
  const quote = { text: 'same', sourceTurnId: 'turn', truncated: false };
  const turns = groupHistoryTurns([answer('one', 1), answer('two', 2)]);
  assert.equal(quoteTurnIndex(turns, sentQuoteSource(quote, 'main')!), 0);
  const resolve = passageSources(turns, false);
  assert.equal(resolve(quote, 'main'), undefined);
  assert.equal(resolve({ ...quote, sourceMessageId: 'two' }, 'main'), 'row/2');
  const edge = groupHistoryTurns([answer('two', 2)]);
  assert.equal(passageSources(edge, true)(quote, 'main'), undefined);
  assert.equal(passageSources(edge, false)(quote, 'main'), 'row/2');
});

test('side marks come from the first live question, never a follow-up on a partial page', async () => {
  const question = (sequence: number) => ({
    ...answer('user', sequence).first,
    role: 'user' as const,
    quotes: [{ text: 'same', sourceMessageId: 'body/' + sequence, truncated: false }],
  });
  const page = {
    kind: 'ready' as const,
    chunks: [question(65), question(66)],
    before: null,
    through: 100,
    after: { position: question(66).position, offset: 4 },
  };
  for (const prefix of [0, 64]) {
    let seen = 0;
    const quotes = await firstSideQuotes(
      async (position, through) => {
        assert.equal(through, seen ? 100 : null);
        assert.deepEqual(
          position,
          seen
            ? { kind: 'after', cursor: { position: question(seen).position, offset: 4 } }
            : { kind: 'after_event', sequence: 0 },
        );
        if (seen === prefix) return page;
        const chunks = Array.from({ length: 8 }, (_, i) => answer('intro', seen + i + 1).first);
        seen += chunks.length;
        return { ...page, chunks, after: { position: chunks.at(-1)!.position, offset: 4 } };
      },
      () => true,
    );
    assert.deepEqual(quotes, question(65).quotes);
  }
  assert.equal(
    await firstSideQuotes(
      async () => page,
      () => false,
    ),
    undefined,
  );
});

test('a side question on turn 10 keeps turn 20 until its quote is removed', () => {
  const quote = (id: number) => ({
    id,
    sourceKey: String(id),
    reference: { text: 'same' },
    anchor: rowAnchor(answer(String(id), id))!,
  });
  const later = quote(20);
  const selected = quote(10);
  const source = { kind: 'row' as const, anchor: selected.anchor, preview: 'same' };
  assert.deepEqual(sideDraftAnchor(source, [later, selected]), later.anchor);
  assert.deepEqual(sideDraftAnchor(source, []), selected.anchor);
});
