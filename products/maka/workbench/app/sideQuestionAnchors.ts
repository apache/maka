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

import type {
  HistoryQuote,
  HistoryRowAddress,
  QuoteRef,
} from '../../../../packages/plugin-sdk/src/index.js';
import { historyTurnKey, sameHistoryRow, type Row } from './history.ts';

export type SideAnchorRow = {
  position?: HistoryRowAddress;
  field?: string;
  turnId?: string;
  messageId?: string;
};

/** Whether a draft quote belongs to the current conversation (or carries no session provenance). */
export function quoteFromSession(quote: QuoteRef, sessionId: string): boolean {
  if (quote.transcript) return false;
  return !quote.source?.sessionId || quote.source.sessionId === sessionId;
}

/**
 * Resolves the fork anchor for a finished Turn: prefers its last `body` row and falls
 * back to its last positioned row (covering Baka Turns with only `SendUser`/`sleep` tool
 * rows as well as snapshot Turns in forked sessions). Returns `null` while the Turn is
 * still running.
 */
export function positionOfTurn(
  rows: readonly SideAnchorRow[],
  turnId: string,
  runningTurn: string | null,
): HistoryRowAddress | null {
  if (turnId === runningTurn) return null;
  const body = rows.findLast(
    (row) => row.position && row.field === 'body' && row.turnId === turnId,
  );
  if (body?.position) return body.position;
  return rows.findLast((row) => row.position && row.turnId === turnId)?.position ?? null;
}

/**
 * Whether `anchor` points at any positioned row belonging to `turnId` (live or snapshot).
 * Uses `historyTurnKey` + `byTurn` directly so per-row matching stays O(turn size).
 */
export function turnHasPosition(
  byTurn: ReadonlyMap<string, readonly SideAnchorRow[]>,
  turnId: string,
  anchor: HistoryRowAddress,
  turnKey?: string,
): boolean {
  const key = historyTurnKey({ position: anchor, turnId });
  if (key === undefined) return false;
  if (turnKey !== undefined && turnKey !== key) return false;
  const turn = byTurn.get(key);
  return turn?.some((row) => row.position && sameHistoryRow(row.position, anchor)) ?? false;
}

/** Whether a quote in this session originates from the currently active (unfinished) Turn. */
export function isRunningQuote(
  quote: QuoteRef,
  sessionId: string,
  rows: readonly SideAnchorRow[],
  runningTurn: string | null,
): boolean {
  if (runningTurn === null || !quoteFromSession(quote, sessionId)) return false;
  if (quote.sourceTurnId === runningTurn) return true;
  if (quote.sourceMessageId) {
    const match = rows.find((row) => row.messageId === quote.sourceMessageId);
    if (match?.turnId === runningTurn) return true;
  }
  return false;
}

/** Resolves the fork anchor for one draft quote within `sessionId`. */
export function positionOfQuote(
  quote: QuoteRef,
  sessionId: string,
  rows: readonly SideAnchorRow[],
  runningTurn: string | null,
): HistoryRowAddress | null {
  if (!quoteFromSession(quote, sessionId)) return null;
  if (quote.sourceMessageId) {
    const match = rows.find(
      (row) =>
        row.position && row.messageId === quote.sourceMessageId && row.turnId !== runningTurn,
    );
    if (match?.position) return match.position;
  }
  if (quote.sourceTurnId) return positionOfTurn(rows, quote.sourceTurnId, runningTurn);
  return null;
}

export function hasSettledSideAnswer(
  rows: readonly Pick<Row, 'role' | 'field' | 'tool' | 'work' | 'sourceCitation' | 'position'>[],
): boolean {
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (row.position?.kind === 'snapshot' || row.position?.kind === 'imported') continue;
    if (row.role === 'user') return false;
    if (
      row.role === 'assistant' &&
      row.field === 'body' &&
      !row.tool &&
      !row.work &&
      !row.sourceCitation
    ) {
      return true;
    }
  }
  return false;
}

export type SideQuote = {
  text: string;
  turnId?: string;
  messageId?: string;
};

/**
 * Converts persisted side-question history quotes into `SideQuote` entries for `sessionId`,
 * preserving source provenance (`sourceMessageId` / `sourceTurnId`) and filtering out quotes
 * belonging to other sessions.
 */
export function sideQuotesFromHistory(
  quotes: readonly Pick<
    HistoryQuote,
    'text' | 'truncated' | 'sourceMessageId' | 'sourceTurnId' | 'sourceSessionId'
  >[],
  sessionId: string,
): SideQuote[] {
  const result: SideQuote[] = [];
  for (const quote of quotes) {
    if (quote.sourceSessionId && quote.sourceSessionId !== sessionId) continue;
    const text = quote.truncated ? quote.text.replace(/(…|\.\.\.)$/, '') : quote.text;
    if (!text) continue;
    result.push({
      text,
      ...(quote.sourceTurnId ? { turnId: quote.sourceTurnId } : {}),
      ...(quote.sourceMessageId ? { messageId: quote.sourceMessageId } : {}),
    });
  }
  return result;
}

/** Whether any quote lacks exact source identity and therefore needs anchored-turn fallback. */
export function sideQuotesNeedAnchoredTurn(quotes: readonly SideQuote[]): boolean {
  return quotes.some((quote) => !quote.messageId && !quote.turnId);
}

/**
 * Merges quotes loaded from a side question's history without clobbering richer in-memory
 * entries written at fork time or caching an empty array before the first user turn lands.
 */
export function mergeLoadedSideQuotes(
  current: ReadonlyMap<string, readonly SideQuote[]>,
  sessionId: string,
  loaded: readonly SideQuote[] | null,
): ReadonlyMap<string, readonly SideQuote[]> {
  if (loaded === null || current.has(sessionId)) return current;
  return new Map(current).set(sessionId, loaded);
}

/** Passages from a side question that apply to a row (exact message/turn, else anchored turn). */
export function sideQuotesForRow(
  quotes: readonly SideQuote[],
  row: Pick<SideAnchorRow, 'messageId' | 'turnId'>,
  inAnchoredTurn: boolean,
): string[] {
  return quotes
    .filter((quote) =>
      quote.messageId
        ? quote.messageId === row.messageId
        : quote.turnId
          ? quote.turnId === row.turnId
          : inAnchoredTurn,
    )
    .map((quote) => quote.text);
}

/** Passages quoted by an open unsent side-question card that belong to a row. */
export function pendingSideQuotesForRow(
  pending: readonly QuoteRef[],
  sessionId: string,
  row: Pick<SideAnchorRow, 'messageId' | 'turnId'>,
): string[] {
  return pending
    .filter(
      (quote) =>
        quoteFromSession(quote, sessionId) &&
        (quote.sourceMessageId
          ? row.messageId === quote.sourceMessageId
          : !!quote.sourceTurnId && row.turnId === quote.sourceTurnId),
    )
    .map((quote) => quote.text);
}

/** Passages quoted by an open unsent side-question card that belong to a Baka message. */
export function pendingSideQuotesForBakaMessage(
  pending: readonly QuoteRef[],
  sessionId: string,
  turnId: string,
  messageSequence: number,
): string[] {
  return pendingSideQuotesForRow(pending, sessionId, {
    messageId: `baka/${messageSequence}`,
    turnId,
  });
}

/**
 * Filters side questions for the bottom SideNotes strip: always keeps questions without an
 * inline mark, and keeps underlined ones that are working, waiting for the user, or unread only
 * while their side card is closed (avoiding bottom-strip flicker while the card is open).
 */
export function visibleSideNotes<
  T extends { readonly id: string; readonly activity: string; readonly hasUnread: boolean },
>(questions: readonly T[], markedIds: ReadonlySet<string>, shownId: string | null): T[] {
  return questions.filter(
    (item) =>
      !markedIds.has(item.id) ||
      (shownId !== item.id && (item.activity !== 'idle' || item.hasUnread)),
  );
}
