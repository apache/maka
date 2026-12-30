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

import { trimHostWhitespace } from '../hostText.ts';
import type { DraftQuote } from './chat';

export function updateQuoteNote(quotes: readonly DraftQuote[], id: number, value: string) {
  const note = trimHostWhitespace(value) ? value : undefined;
  return quotes.map((quote) => {
    if (quote.id !== id || (quote.reference.note ?? undefined) === note) return quote;
    const reference = { ...quote.reference };
    if (note === undefined) delete reference.note;
    else reference.note = note;
    return { ...quote, reference };
  });
}

export function consumeSentQuotes(current: readonly DraftQuote[], sent: readonly DraftQuote[]) {
  const snapshot = new Set(sent);
  return current.filter((quote) => !snapshot.has(quote));
}

export function findDraftQuote(
  quotes: readonly DraftQuote[],
  quote: Pick<DraftQuote, 'sourceKey' | 'reference'>,
) {
  return quotes.find(
    (item) => item.sourceKey === quote.sourceKey && item.reference.text === quote.reference.text,
  );
}

export function mergePendingQuotes(current: readonly DraftQuote[], pending: readonly DraftQuote[]) {
  let merged = [...current];
  for (const quote of pending) {
    const existing = findDraftQuote(merged, quote);
    if (!existing) {
      merged.push(quote);
      continue;
    }
    const note = quote.reference.note;
    if (!note || existing.reference.note === note) continue;
    if (existing.reference.note) return;
    merged = updateQuoteNote(merged, existing.id, note);
  }
  return merged;
}

export function saveQuoteComment(
  quotes: readonly DraftQuote[],
  quote: DraftQuote,
  note: string,
  limit: number,
): readonly DraftQuote[] | undefined {
  const existing = findDraftQuote(quotes, quote);
  if (existing) return updateQuoteNote(quotes, existing.id, note);
  if (quotes.length >= limit) return;
  const reference = { ...quote.reference };
  if (trimHostWhitespace(note)) reference.note = note;
  else delete reference.note;
  return [...quotes, { ...quote, reference }];
}
