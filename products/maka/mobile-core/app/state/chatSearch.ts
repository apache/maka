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

export function chatSearchKeyScope(options: {
  unobstructed: boolean;
  covered?: boolean;
  room?: { pluginSpaceActive: boolean; spacesOpen: boolean };
  focused: boolean;
}): 'always' | 'notEditing' | undefined {
  if (!options.unobstructed || options.covered) return;
  if (options.room?.pluginSpaceActive || options.room?.spacesOpen) return;
  return options.focused ? 'always' : 'notEditing';
}

export function canMoveSearch(total: number) {
  return total > 1;
}

export type ReadingGutter = {
  width: number;
  height: number;
  scale: number;
  safeTop: number;
  listTop: number;
};

export function readingGutter(
  previous: ReadingGutter | undefined,
  current: ReadingGutter | undefined,
) {
  if (
    previous &&
    current &&
    previous.width === current.width &&
    previous.height === current.height &&
    previous.scale === current.scale &&
    previous.safeTop === current.safeTop
  )
    return previous;
  return current;
}

export function transcriptInsets(options: {
  safeTop: number;
  contextHeight: number;
  searchHeight?: number;
  roomHeader: boolean;
}) {
  const gap = 6;
  const overlayTop = options.safeTop + gap;
  const belowOverlay = overlayTop + (options.searchHeight ?? options.contextHeight) + gap;
  const headerTop = options.roomHeader && options.searchHeight === undefined ? belowOverlay : null;
  return { overlayTop, headerTop, listTop: headerTop === null ? belowOverlay : 8 };
}

export function createChatSearch(query: string) {
  const needle = query.trim().toLowerCase();
  let cache = new Map<string, { text: string; matches: boolean }>();
  let hits: Pick<SearchHit, 'key' | 'rowKey' | 'index'>[] = [];
  let selected = -1;

  const current = (): SearchHit | null => {
    const hit = hits[selected];
    return hit ? { ...hit, position: selected + 1, total: hits.length } : null;
  };

  const update = (rows: readonly SearchRow[]) => {
    if (!needle) return null;
    const active = hits[selected];
    const next: typeof cache = new Map();
    hits = [];
    selected = -1;

    const matches = (key: string, text: string, room: boolean) => {
      let entry = cache.get(key);
      if (!entry || entry.text !== text) {
        const body = room ? roomText(text) : text;
        entry = { text, matches: body.toLowerCase().includes(needle) };
      }
      next.set(key, entry);
      return entry.matches;
    };

    rows.forEach((row, index) => {
      let key: string | undefined;
      if (row.kind === 'agent') {
        for (const body of row.bodies) {
          if (key !== undefined && body.key !== active?.key) continue;
          if (!matches(body.key, body.text, false)) continue;
          key = body.key;
          if (!active || key === active.key) break;
        }
      } else if (
        row.message.deletedAt == null &&
        matches(row.key, row.message.content.text, true)
      ) {
        key = row.key;
      }
      if (key === undefined) return;
      if (key === active?.key || (selected === -1 && row.key === active?.rowKey))
        selected = hits.length;
      hits.push({ key, rowKey: row.key, index });
    });
    cache = next;
    if (selected === -1) selected = hits.length - 1;
    return current();
  };

  const move = (step: -1 | 1) => {
    if (!hits.length) return null;
    selected = (selected + step + hits.length) % hits.length;
    return current();
  };

  return { update, move };
}
