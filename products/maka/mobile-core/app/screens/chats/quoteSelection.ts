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

import { trimHostWhitespace } from '../../hostText.ts';
import type { AgentHistoryChunk } from '../../bridge';
import type { HistoryRow, SideAnchor } from '../../state/chat';
import { isCompleteHistoryRow } from '../../state/earlierPages.ts';

export type SentQuote = NonNullable<AgentHistoryChunk['quotes']>[number];

export function canLocateSentQuote(quote: SentQuote, sessionId: string) {
  return (
    (quote.sourceSessionId == null || quote.sourceSessionId === sessionId) &&
    !!(quote.sourceMessageId || quote.sourceTurnId)
  );
}

export function sentQuoteSource(quote: SentQuote, sessionId: string) {
  if (!canLocateSentQuote(quote, sessionId)) return;
  const { sourceMessageId, sourceTurnId } = quote;
  // Combined replies deliberately omit the message ID. Never relax a missing
  // message match to its turn: the prompt and answer share that turn.
  return (row: AgentHistoryChunk) =>
    row.offset === 0 &&
    row.field === 'body' &&
    !row.work &&
    !row.tool &&
    !row.sourceCitation &&
    (sourceTurnId == null || row.turnId === sourceTurnId) &&
    (sourceMessageId == null ? row.role === 'assistant' : row.messageId === sourceMessageId);
}

export function uniqueQuoteSource(
  turns: readonly { bodies: readonly HistoryRow[] }[],
  matches: (row: AgentHistoryChunk) => boolean,
): number | undefined {
  let found: number | undefined;
  for (const [index, turn] of turns.entries()) {
    for (const body of turn.bodies) {
      if (!matches(body.first)) continue;
      if (found !== undefined || !isCompleteHistoryRow(body)) return;
      found = index;
    }
  }
  return found;
}

export const replySource = (row: HistoryRow) =>
  row.first.role === 'assistant' &&
  row.first.field === 'body' &&
  !row.first.sourceCitation &&
  !!trimHostWhitespace(row.text);

export function replyQuoteRows(
  bodies: readonly HistoryRow[],
  selected: readonly HistoryRow[] | undefined,
  field: (row: HistoryRow) => string,
) {
  const rows = bodies.filter(replySource);
  if (selected) {
    const fields = new Set(rows.map(field));
    if (selected.some((row) => replySource(row) && !fields.has(field(row)))) return;
  }
  return rows;
}

export const rowAnchor = (row: HistoryRow): SideAnchor | undefined => {
  const body = row.first;
  if (
    body.position &&
    body.role === 'assistant' &&
    body.field === 'body' &&
    !body.sourceCitation &&
    (body.finalOutput || body.position.kind !== 'live')
  )
    return { position: body.position, order: body.order };
};

export const lastAnchoredRow = (rows: readonly HistoryRow[]) => rows.findLast(rowAnchor);

export const replyAnchor = (rows: readonly HistoryRow[]) => {
  const row = lastAnchoredRow(rows);
  return row && rowAnchor(row);
};

export function foldedReplySegment(
  rows: readonly HistoryRow[],
  selected: readonly HistoryRow[],
  field: (row: HistoryRow) => string,
) {
  const fields = new Set(selected.map(field));
  const index = rows.findIndex((row) => row.first.role === 'assistant' && fields.has(field(row)));
  if (index < 0) return;
  const boundary = (row: HistoryRow) =>
    row.first.role === 'user' &&
    !row.first.work &&
    (row.first.origin?.kind === 'goal' ||
      !!row.text ||
      !!row.first.quotes?.length ||
      !!row.first.attachments?.length);
  let start = index;
  while (start > 0 && !boundary(rows[start - 1])) start--;
  let end = index + 1;
  while (end < rows.length && !boundary(rows[end])) end++;
  return rows
    .slice(start, end)
    .filter(
      ({ first, text }) =>
        text && !first.work && !first.tool && first.role !== 'user' && first.field === 'body',
    );
}

export function exceedsQuoteLimit(
  existing: readonly { sourceKey: string; reference: { text: string } }[],
  additions: readonly { sourceKey: string; reference: { text: string } }[],
  limit: number,
) {
  const keys = new Map<string, Set<string>>();
  for (const quote of existing) {
    const texts = keys.get(quote.sourceKey) ?? new Set<string>();
    texts.add(quote.reference.text);
    keys.set(quote.sourceKey, texts);
  }
  let count = existing.length;
  for (const quote of additions) {
    const text = trimHostWhitespace(quote.reference.text);
    const texts = keys.get(quote.sourceKey) ?? new Set<string>();
    if (texts.has(text)) continue;
    texts.add(text);
    keys.set(quote.sourceKey, texts);
    if (++count > limit) return true;
  }
  return false;
}
