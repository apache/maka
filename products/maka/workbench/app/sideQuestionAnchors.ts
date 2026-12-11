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

import type { HistoryRowAddress, QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import { sameHistoryRow } from './history.ts';

export type SideAnchorRow = {
  position?: HistoryRowAddress;
  field?: string;
  turnId?: string;
  messageId?: string;
};

/** Whether a draft quote belongs to the current conversation (or carries no session provenance). */
export function quoteFromSession(quote: QuoteRef, sessionId: string): boolean {
  return !quote.source?.sessionId || quote.source.sessionId === sessionId;
}

/**
 * Resolves the fork anchor for a finished Turn: prefers its last `body` row and falls
 * back to its last positioned row (covering Bot Turns with only `SendUser`/`sleep` tool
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

/** Whether `anchor` points at any positioned row belonging to `turnId` (live or snapshot). */
export function turnHasPosition(
  rows: readonly SideAnchorRow[],
  byTurn: ReadonlyMap<string, readonly SideAnchorRow[]>,
  turnId: string,
  anchor: HistoryRowAddress,
): boolean {
  const turn = byTurn.get(turnId);
  if (turn?.some((row) => row.position && sameHistoryRow(row.position, anchor))) return true;
  return rows.some(
    (row) => row.position && row.turnId === turnId && sameHistoryRow(row.position, anchor),
  );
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

/** Latest finished row position in the conversation, preferring `body` rows. */
export function latestRowPosition(
  rows: readonly SideAnchorRow[],
  runningTurn: string | null,
): HistoryRowAddress | null {
  return (
    rows.findLast((row) => row.position && row.field === 'body' && row.turnId !== runningTurn)
      ?.position ??
    rows.findLast((row) => row.position && row.turnId !== runningTurn)?.position ??
    null
  );
}

/**
 * Whether the current draft quotes can open a side question right now.
 * Quotes taken from an active Turn block side-question creation until that Turn finishes,
 * preventing a silent fallback to an earlier Turn.
 */
export function canAskDraftQuotes(
  quotes: readonly QuoteRef[],
  sessionId: string,
  rows: readonly SideAnchorRow[],
  runningTurn: string | null,
): boolean {
  if (quotes.length === 0) return false;
  if (quotes.some((quote) => isRunningQuote(quote, sessionId, rows, runningTurn))) return false;
  const hasQuoteAnchor = quotes.some(
    (quote) => positionOfQuote(quote, sessionId, rows, runningTurn) !== null,
  );
  return hasQuoteAnchor || latestRowPosition(rows, runningTurn) !== null;
}

/** Resolves the fork anchor for the current draft quotes, or `null` if blocked/unavailable. */
export function resolveDraftQuotesAnchor(
  quotes: readonly QuoteRef[],
  sessionId: string,
  rows: readonly SideAnchorRow[],
  runningTurn: string | null,
  latestOf: (positions: readonly HistoryRowAddress[]) => HistoryRowAddress,
): HistoryRowAddress | null {
  if (quotes.length === 0) return null;
  if (quotes.some((quote) => isRunningQuote(quote, sessionId, rows, runningTurn))) return null;
  const positions = quotes
    .map((quote) => positionOfQuote(quote, sessionId, rows, runningTurn))
    .filter((pos): pos is HistoryRowAddress => pos !== null);
  return positions.length > 0 ? latestOf(positions) : latestRowPosition(rows, runningTurn);
}
