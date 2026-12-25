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

import type { DiffLineRange, DiffSide } from 'nsh/base';

type Line = { number: number; row: number; text: string };
export type Selection = DiffLineRange & { anchor: number };

// Unified rows interleave deletions and additions. NSH ranges index only one
// side, with no slots for the omitted lines between patch hunks.
export function diffLines(patch: string) {
  const sides: Record<DiffSide, Line[]> = { old: [], new: [] };
  const rows: Selection[] = [];
  let old = 0;
  let next = 0;
  let remaining = 0;
  for (const raw of patch.split('\n')) {
    const header = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(raw);
    if (header) {
      old = Number(header[1]);
      next = Number(header[3]);
      remaining = Number(header[2] ?? 1) + Number(header[4] ?? 1);
      continue;
    }
    if (remaining <= 0 || raw.startsWith('\\')) continue;
    const side = raw[0] === '-' ? 'old' : 'new';
    const start = sides[side].length;
    const row = rows.length;
    const text = raw === '\r' ? raw : raw.slice(1);
    remaining -= raw[0] === '+' || raw[0] === '-' ? 1 : 2;
    if (raw[0] !== '+') sides.old.push({ number: old++, row, text });
    if (raw[0] !== '-') sides.new.push({ number: next++, row, text });
    rows.push({ side, start, end: start, anchor: start });
  }

  function headIndex({ anchor, start, end }: Selection) {
    return anchor === start ? end : start;
  }

  function headText(range: Selection) {
    return sides[range.side][headIndex(range)].text;
  }

  function move(current: Selection | null, delta: -1 | 1, extend: boolean) {
    if (!current) return rows[0];
    const { side, anchor } = current;
    const head = headIndex(current);
    if (!extend) return rows[sides[side][head].row + delta];
    const target = head + delta;
    if (!sides[side][target]) return;
    return { side, anchor, start: Math.min(anchor, target), end: Math.max(anchor, target) };
  }

  function label({ side, start, end }: DiffLineRange, compact = false) {
    const first = sides[side][start].number;
    const last = sides[side][end].number;
    if (start === end) return String(first);
    if (last - first === end - start) return first + '-' + last;
    if (compact) return first + '…' + last;
    const spans: string[] = [];
    let from = first;
    for (let i = start; i <= end; i++) {
      const n = sides[side][i].number;
      if (i === end || sides[side][i + 1].number !== n + 1) {
        spans.push(from === n ? String(n) : from + '-' + n);
        if (i < end) from = sides[side][i + 1].number;
      }
    }
    return spans.join(',');
  }

  function snippet({ side, start, end }: DiffLineRange) {
    return sides[side]
      .slice(start, end + 1)
      .map((line) => line.text)
      .join('\n');
  }

  const defaultQuote = rows[sides.new[0]?.row ?? 0];
  function revealLine(selection: Selection) {
    return sides[selection.side][headIndex(selection)].number - 1;
  }
  return { defaultQuote, move, label, snippet, revealLine, headText };
}
