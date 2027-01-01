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

import type { DisplayTurn } from './historyTurns';
import { isCompleteHistoryRow } from './earlierPages.ts';

export type Order = [number[], number, number];
export type CachedMessage = { order: Order; mine: boolean; text: string };

export function visibleHistory(turns: readonly DisplayTurn[]) {
  const rows: CachedMessage[] = [];
  for (const turn of turns) {
    if (turn.baka) {
      const publication = turn.baka;
      const text = publication.files?.body ?? publication.text;
      const { path, itemIndex } = turn.first.order;
      const seq = Number(publication.part.slice('baka/'.length));
      if (text.trim() && Number.isSafeInteger(seq))
        rows.push({ order: [path, itemIndex, seq + 1], mine: false, text });
      continue;
    }
    for (const row of turn.bodies) {
      const ch = row.first;
      if (
        ch.role !== turn.role ||
        ch.field !== 'body' ||
        ch.origin ||
        ch.sourceCitation ||
        ch.tool ||
        ch.work ||
        ch.compaction ||
        !isCompleteHistoryRow(row) ||
        !row.text.trim()
      )
        continue;
      const { path, itemIndex } = ch.order;
      rows.push({ order: [path, itemIndex, 0], mine: turn.role === 'user', text: row.text });
    }
  }
  return rows;
}

export function compareOrders(a: Order, b: Order) {
  for (let i = 0; i < Math.min(a[0].length, b[0].length); i++) {
    if (a[0][i] !== b[0][i]) return a[0][i] - b[0][i];
  }
  return a[0].length - b[0].length || a[1] - b[1] || a[2] - b[2];
}
export function localKey([path, index, pub]: Order) {
  return pub ? 'publication/' + pub : path.join('/') + ':' + index;
}

export interface Projection {
  rows: CachedMessage[];
  title?: string;
  start?: Order;
  end?: Order;
  complete: boolean;
  baka: boolean;
}
export function historyPatch(
  previous: Projection | undefined,
  next: Projection,
): Projection | undefined {
  if (!previous || previous.baka !== next.baka) return next;
  const same = (a: CachedMessage, b: CachedMessage) =>
    compareOrders(a.order, b.order) === 0 && a.mine === b.mine && a.text === b.text;
  const offset = next.rows.length - previous.rows.length;
  const before = previous.start ?? previous.rows[0]?.order;
  const after = next.start ?? next.rows[0]?.order;
  if (
    !previous.complete &&
    before &&
    previous.rows.length &&
    offset >= 0 &&
    (next.complete || (after && compareOrders(after, before) < 0)) &&
    previous.rows.every((row, i) => same(row, next.rows[offset + i]))
  ) {
    return { ...next, start: after, end: previous.rows[0].order, rows: next.rows.slice(0, offset) };
  }
  if (
    previous.complete !== next.complete ||
    (previous.start && next.start
      ? compareOrders(previous.start, next.start) !== 0
      : previous.start !== next.start)
  )
    return next;
  let i = 0;
  while (i < previous.rows.length && i < next.rows.length) {
    const a = previous.rows[i],
      b = next.rows[i];
    if (!same(a, b)) break;
    i++;
  }
  if (i === previous.rows.length && i === next.rows.length) {
    if (previous.title === next.title) return;
    return { ...next, rows: [], complete: false, start: undefined };
  }
  const a = previous.rows[i]?.order,
    b = next.rows[i]?.order;
  const start = !a ? b : !b || compareOrders(a, b) < 0 ? a : b;
  return { ...next, complete: false, start, rows: next.rows.slice(i) };
}
