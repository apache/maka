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

import { roomText } from './roomDraft.ts';

export type SearchRow =
  | { kind: 'agent'; key: string; bodies: readonly { key: string; text: string }[] }
  | {
      kind: 'room';
      key: string;
      message: { content: { text: string }; deletedAt?: number | null };
    };

export interface SearchHit {
  key: string;
  rowKey: string;
  index: number;
  position: number;
  total: number;
}

interface Matches {
  key: string;
  rowKey: string;
  index: number;
  start: number;
  count: number;
}

export function createChatSearch(query: string) {
  const needle = query.trim().toLowerCase();
  let cache = new Map<string, { text: string; count: number }>();
  let groups: Matches[] = [];
  let selected = 0;
  let occurrence = 0;
  let total = 0;

  const current = (): SearchHit | null => {
    const group = groups[selected];
    if (!group) return null;
    return {
      key: group.key,
      rowKey: group.rowKey,
      index: group.index,
      position: group.start + occurrence + 1,
      total,
    };
  };

  const update = (rows: readonly SearchRow[]) => {
    if (!needle) return null;
    const active = groups[selected];
    const next = new Map<string, { text: string; count: number }>();
    groups = [];
    total = 0;
    selected = -1;

    const add = (index: number, key: string, text: string) => {
      const row = rows[index];
      let entry = cache.get(key);
      if (!entry || entry.text !== text) {
        const body = (row.kind === 'room' ? roomText(text) : text).toLowerCase();
        let count = 0;
        for (
          let at = body.indexOf(needle);
          at !== -1;
          at = body.indexOf(needle, at + needle.length)
        )
          count++;
        entry = { text, count };
      }
      next.set(key, entry);
      if (!entry.count) return;
      if (key === active?.key) {
        selected = groups.length;
        occurrence = Math.min(occurrence, entry.count - 1);
      }
      groups.push({ key, rowKey: row.key, index, start: total, count: entry.count });
      total += entry.count;
    };

    rows.forEach((row, index) => {
      if (row.kind === 'agent') {
        for (const body of row.bodies) add(index, body.key, body.text);
      } else if (row.message.deletedAt == null) {
        add(index, row.key, row.message.content.text);
      }
    });
    cache = next;
    if (selected === -1 && groups.length) {
      selected = groups.length - 1;
      occurrence = groups[selected].count - 1;
    }
    return current();
  };

  const move = (step: -1 | 1) => {
    if (!groups.length) return null;
    occurrence += step;
    if (occurrence < 0 || occurrence >= groups[selected].count) {
      selected = (selected + step + groups.length) % groups.length;
      occurrence = step === 1 ? 0 : groups[selected].count - 1;
    }
    return current();
  };

  return { update, move };
}
