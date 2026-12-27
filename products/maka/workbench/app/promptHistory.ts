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

export interface PromptHistoryCursor {
  readonly index: number;
  readonly text: string;
  readonly draft: string;
  readonly untouched: boolean;
}

export interface PromptHistorySelection {
  readonly start: number;
  readonly end: number;
}

export function dedupePromptHistory(entries: readonly string[], limit = 100): string[] {
  const result: string[] = [];
  for (const entry of entries) {
    if (!entry.trim()) continue;
    if (result.at(-1) === entry) continue;
    result.push(entry);
  }
  return result.length > limit ? result.slice(-limit) : result;
}

function activePromptHistoryCursor(
  cursor: PromptHistoryCursor | null,
  text: string,
): PromptHistoryCursor | null {
  return cursor !== null && cursor.text === text ? cursor : null;
}

function resolveCursorIndex(entries: readonly string[], cursor: PromptHistoryCursor): number {
  if (cursor.index >= 0 && cursor.index < entries.length && entries[cursor.index] === cursor.text) {
    return cursor.index;
  }
  const found = entries.lastIndexOf(cursor.text);
  return found >= 0 ? found : entries.length - 1;
}

export function promptHistoryDirections(
  entries: readonly string[],
  cursor: PromptHistoryCursor | null,
  source: string,
  selection: PromptHistorySelection,
  display = source,
): { up: boolean; down: boolean } {
  const active = activePromptHistoryCursor(cursor, source);
  if (active === null) {
    return { up: source === '' && entries.length > 0, down: false };
  }
  if (!/[\r\n]/.test(display) || active.untouched) {
    return { up: true, down: true };
  }
  if (selection.start !== selection.end) {
    return { up: false, down: false };
  }
  return {
    up: !/[\r\n]/.test(display.slice(0, selection.start)),
    down: !/[\r\n]/.test(display.slice(selection.end)),
  };
}

export function stepPromptHistory(
  entries: readonly string[],
  cursor: PromptHistoryCursor | null,
  text: string,
  direction: -1 | 1,
): { cursor: PromptHistoryCursor | null; text: string } | null {
  const active = activePromptHistoryCursor(cursor, text);
  if (direction === -1) {
    if (entries.length === 0) return null;
    if (active === null) {
      if (text !== '') return null;
      const index = entries.length - 1;
      const recalled = entries[index]!;
      return {
        cursor: { index, text: recalled, draft: text, untouched: true },
        text: recalled,
      };
    }
    const current = resolveCursorIndex(entries, active);
    const nextIndex = Math.max(0, current - 1);
    if (nextIndex === current && entries[nextIndex] === active.text) return null;
    const recalled = entries[nextIndex]!;
    return {
      cursor: { index: nextIndex, text: recalled, draft: active.draft, untouched: true },
      text: recalled,
    };
  }
  if (active === null) return null;
  if (entries.length === 0) {
    return { cursor: null, text: active.draft };
  }
  const current = resolveCursorIndex(entries, active);
  if (current + 1 >= entries.length) {
    return { cursor: null, text: active.draft };
  }
  const nextIndex = current + 1;
  const recalled = entries[nextIndex]!;
  return {
    cursor: { index: nextIndex, text: recalled, draft: active.draft, untouched: true },
    text: recalled,
  };
}

export function touchPromptHistoryCursor(
  cursor: PromptHistoryCursor | null,
  source: string,
  selection: PromptHistorySelection,
  display = source,
): PromptHistoryCursor | null {
  const active = activePromptHistoryCursor(cursor, source);
  if (active === null) return null;
  if (!active.untouched) return active;
  if (selection.start === display.length && selection.end === display.length) return active;
  return { ...active, untouched: false };
}
