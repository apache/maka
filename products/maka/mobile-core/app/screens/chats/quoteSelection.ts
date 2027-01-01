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
import type { AgentHistoryChunk, AgentHistoryPage, HistoryPosition } from '../../bridge';
import type { DisplayTurn, RoomTranscriptRow } from '../../state/historyTurns';
import type { CachedMessage } from '../../state/offlineHistory';
import type { DraftQuote, HistoryRow, SideAnchor } from '../../state/chat';
import {
  assertHistoryAdvance,
  compareHistoryRows,
  isCompleteHistoryRow,
} from '../../state/earlierPages.ts';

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

export function passageRange(plain: string, text: string) {
  // NSH trims and matches each line/cell independently, taking its first hit.
  if (!text || text.trim() !== text || /[\n\r\t]/.test(text)) return;
  const start = plain.indexOf(text);
  if (start < 0 || plain.indexOf(text, start + 1) >= 0) return;
  return { start, end: start + text.length };
}

export function quoteReturnKey(
  row: DisplayTurn | RoomTranscriptRow | { kind: 'local'; key: string; message: CachedMessage },
) {
  if (row.kind === 'agent' && row.baka) return row.baka.part;
  if (row.kind === 'local' && row.message.order[2]) return 'baka/' + (row.message.order[2] - 1);
  return row.key;
}

export function quoteTurnIndex(
  rows: readonly (DisplayTurn | { kind: 'local' | 'room' })[],
  matches: (row: AgentHistoryChunk) => boolean,
  publication?: string,
) {
  if (publication)
    return rows.findIndex(
      (row) => row.kind === 'agent' && row.baka?.part === publication && matches(row.first),
    );
  return rows.findLastIndex(
    (row) => row.kind === 'agent' && row.bodies.some(({ first }) => matches(first)),
  );
}

export function passageSources(turns: readonly DisplayTurn[], hasMoreBefore: boolean) {
  type Source = { key: string; turnId?: string | null; row?: HistoryRow };
  const messages = new Map<string, Source | null>();
  const byTurn = new Map<string, Source | null>();
  const add = (map: Map<string, Source | null>, id: string, source: Source | null) =>
    map.set(id, map.has(id) ? null : source);
  if (hasMoreBefore && turns[0]?.first.turnId) byTurn.set(turns[0].first.turnId, null);
  for (const turn of turns) {
    if (turn.baka) {
      const { turnId } = turn.first;
      add(messages, turn.baka.part, { key: turn.baka.part, turnId });
      if (turnId) byTurn.set(turnId, null);
    }
    if (turn.folded && turn.first.turnId) byTurn.set(turn.first.turnId, null);
    for (const row of turn.bodies) {
      const { role, sourceCitation, messageId, turnId } = row.first;
      if (role !== 'assistant' || sourceCitation) continue;
      const source = { key: row.key, turnId, row };
      if (messageId) add(messages, messageId, source);
      if (turnId) add(byTurn, turnId, source);
    }
  }
  return (quote: SentQuote, sessionId: string) => {
    if (quote.truncated || quote.forwarded || !canLocateSentQuote(quote, sessionId)) return;
    const { sourceMessageId, sourceTurnId } = quote;
    const source = sourceMessageId ? messages.get(sourceMessageId) : byTurn.get(sourceTurnId!);
    if (!source || (sourceTurnId && source.turnId !== sourceTurnId)) return;
    if (!source.row || isCompleteHistoryRow(source.row)) return source.key;
  };
}

export async function firstSideQuotes(
  read: (position: HistoryPosition, through: number | null) => Promise<AgentHistoryPage>,
  current: () => boolean,
) {
  let page = await read({ kind: 'after_event', sequence: 0 }, null);
  while (current() && page.kind === 'ready') {
    const user = page.chunks.find(
      (row) => row.position.kind === 'live' && row.role === 'user' && row.offset === 0 && !row.work,
    );
    if (user) return user.quotes ?? [];
    const cursor = page.after;
    if (!cursor) return;
    page = await read({ kind: 'after', cursor }, page.through);
    if (page.kind === 'ready') assertHistoryAdvance(cursor, page.after, page.chunks.length);
  }
}

export type SideDraftSource =
  | { kind: 'row'; anchor: SideAnchor; preview: string }
  | { kind: 'tray' };

export function sideDraftAnchor(source: SideDraftSource, quotes: readonly DraftQuote[]) {
  let latest = source.kind === 'row' ? source.anchor : undefined;
  for (const { anchor } of quotes) {
    if (!anchor) return;
    if (!latest || compareHistoryRows(anchor, latest) > 0) latest = anchor;
  }
  return latest;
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
