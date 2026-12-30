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

import type { AgentHistoryChunk, AgentHistoryPage, HistoryRowAddress } from '../bridge';
import type { HistoryRow } from './chat';

type Page = Pick<Extract<AgentHistoryPage, { kind: 'ready' }>, 'chunks' | 'before'>;
type Cursor = NonNullable<Page['before']>;
const maxEarlierPages = 24;

export const assertHistoryAdvance = (current: unknown, next: unknown, count: number) => {
  if (next != null && (!count || JSON.stringify(current) === JSON.stringify(next)))
    throw new Error('Conversation history did not advance');
};

export function* earlierPages(
  head: AgentHistoryChunk | undefined,
  before: Cursor,
  enough: (chunks: AgentHistoryChunk[]) => boolean,
): Generator<Cursor, Page, Page> {
  const pages: AgentHistoryChunk[][] = [];
  let boundary = head;
  let cursor: Page['before'] = before;
  while (cursor != null && pages.length < maxEarlierPages) {
    const page: Page = yield cursor;
    assertHistoryAdvance(cursor, page.before, page.chunks.length);
    if (boundary) checkFragmentSeam(page.chunks.at(-1), boundary);
    pages.push(page.chunks);
    boundary = page.chunks[0] ?? boundary;
    cursor = page.before;
    if (enough(page.chunks)) break;
  }
  return { chunks: pages.reverse().flat(), before: cursor };
}

export function compareHistoryRows(
  a: Pick<AgentHistoryChunk, 'order'>,
  b: Pick<AgentHistoryChunk, 'order'>,
): number {
  for (let i = 0; i < Math.min(a.order.path.length, b.order.path.length); i++) {
    const order = a.order.path[i] - b.order.path[i];
    if (order) return order;
  }
  return a.order.path.length - b.order.path.length || a.order.itemIndex - b.order.itemIndex;
}

export const chunkEnd = (chunk: AgentHistoryChunk) =>
  chunk.offset + Buffer.byteLength(chunk.text, 'utf8');

export function isCompleteHistoryRow(row: HistoryRow): boolean {
  return row.first.offset === 0 && chunkEnd(row.last) === row.last.totalBytes;
}

export function historyAddressKey(position: HistoryRowAddress): string {
  switch (position.kind) {
    case 'live':
      return JSON.stringify([position.kind, position.sequence, position.fact, position.itemIndex]);
    case 'snapshot':
      return JSON.stringify([
        position.kind,
        position.path,
        position.snapshot,
        position.sequence,
        position.fact,
        position.itemIndex,
      ]);
    case 'imported':
      return JSON.stringify([
        position.kind,
        position.path,
        position.snapshot,
        position.messageOrdinal,
        position.partOrdinal,
      ]);
  }
}

export function sameHistoryField(a: AgentHistoryChunk, b: AgentHistoryChunk) {
  return (
    a.field === b.field &&
    compareHistoryRows(a, b) === 0 &&
    historyAddressKey(a.position) === historyAddressKey(b.position)
  );
}

function checkFragmentSeam(older: AgentHistoryChunk | undefined, next: AgentHistoryChunk) {
  if (
    next.offset > 0 &&
    (!older ||
      !sameHistoryField(older, next) ||
      older.offset >= next.offset ||
      chunkEnd(older) !== next.offset)
  ) {
    throw new Error('Conversation history has a gap at the page boundary');
  }
}

export function joinHistory(older: AgentHistoryChunk[], tail: AgentHistoryChunk[]) {
  const first = tail[0];
  if (!first) return older;
  const prefix: AgentHistoryChunk[] = [];
  for (const row of older) {
    const order = compareHistoryRows(row, first);
    if (order > 0 || (order === 0 && row.offset >= first.offset)) break;
    if (order < 0) {
      prefix.push(row);
      continue;
    }
    if (!sameHistoryField(row, first)) break;
    // The newer window owns row metadata, including on a prefix fetched
    // before it. Only source data specific to the first fragment stays there.
    const text =
      chunkEnd(row) <= first.offset
        ? row.text
        : Buffer.from(row.text)
            .subarray(0, first.offset - row.offset)
            .toString('utf8');
    prefix.push({
      ...first,
      offset: row.offset,
      text,
      attachments: row.attachments,
      quotes: row.quotes,
      citation: row.citation,
      citationAnchor: row.citationAnchor,
      hasReferences: row.hasReferences,
    });
  }
  return [...prefix, ...tail];
}
