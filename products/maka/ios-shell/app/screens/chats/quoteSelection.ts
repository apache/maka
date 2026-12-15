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
import type { HistoryRow } from '../../state/chat';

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
