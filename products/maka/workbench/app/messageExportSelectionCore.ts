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

export type MessageExportSelectionState =
  | { readonly kind: 'idle' }
  | {
      readonly kind: 'selecting';
      readonly epoch: number;
      readonly selectedIds: ReadonlySet<string>;
    };

export interface ExportableHistoryRowLike {
  field: string;
  role: string;
  text: string;
  attachments?: readonly unknown[];
  totalBytes?: number;
}

export interface ExportableBakaMessageLike {
  text: string;
  choices?: unknown;
}

export interface ExportableRoomMessageLike {
  deletedAt?: unknown;
  content: {
    text: string;
    attachments?: readonly unknown[];
  };
}

const HISTORY_SELECTION_PREFIX = 'row:';
const BAKA_SELECTION_PREFIX = 'baka:';

export function historySelectionId(rowId: string): string {
  return `${HISTORY_SELECTION_PREFIX}${rowId}`;
}

export function parseHistorySelectionId(id: string): string | null {
  return id.startsWith(HISTORY_SELECTION_PREFIX) && id.length > HISTORY_SELECTION_PREFIX.length
    ? id.slice(HISTORY_SELECTION_PREFIX.length)
    : null;
}

export function bakaSelectionId(sequence: number): string {
  return `${BAKA_SELECTION_PREFIX}${sequence}`;
}

export function parseBakaSelectionId(id: string): number | null {
  if (!id.startsWith(BAKA_SELECTION_PREFIX) || id.length === BAKA_SELECTION_PREFIX.length) {
    return null;
  }
  const sequence = Number(id.slice(BAKA_SELECTION_PREFIX.length));
  return Number.isSafeInteger(sequence) ? sequence : null;
}

export function isHistoryRowExportable(
  row: ExportableHistoryRowLike,
  options: { allowAssistant: boolean },
): boolean {
  if (row.field !== 'body') return false;
  const hasContent =
    row.text.trim().length > 0 || (row.attachments?.length ?? 0) > 0 || (row.totalBytes ?? 0) > 0;
  if (!hasContent) return false;
  if (row.role === 'user') return true;
  if (row.role === 'assistant') return options.allowAssistant;
  return false;
}

export function isBakaMessageExportable(message: ExportableBakaMessageLike): boolean {
  return message.text.trim().length > 0 || Boolean(message.choices);
}

export function recentBakaReply(ordinal: number) {
  return <T extends ExportableBakaMessageLike>(messages: readonly T[]): T | null => {
    for (let i = messages.length - 1; i >= 0; i--) {
      const message = messages[i]!;
      if (isBakaMessageExportable(message) && --ordinal === 0) return message;
    }
    return null;
  };
}

export function isRoomMessageExportable(
  message: ExportableRoomMessageLike,
  options: { sending?: boolean } = {},
): boolean {
  if (options.sending || Boolean(message.deletedAt)) return false;
  return message.content.text.trim().length > 0 || (message.content.attachments?.length ?? 0) > 0;
}

export function createInitialMessageExportSelection(): MessageExportSelectionState {
  return { kind: 'idle' };
}

export function enterMessageExportSelection(
  initialId?: string,
  epoch = 1,
): MessageExportSelectionState {
  const selectedIds = new Set<string>();
  const normalized = initialId?.trim();
  if (normalized) selectedIds.add(normalized);
  return { kind: 'selecting', epoch, selectedIds };
}

export function exitMessageExportSelection(): MessageExportSelectionState {
  return { kind: 'idle' };
}

export function exitMessageExportSelectionIfEpoch(
  state: MessageExportSelectionState,
  expectedEpoch: number,
): MessageExportSelectionState {
  if (state.kind !== 'selecting' || state.epoch !== expectedEpoch) return state;
  return { kind: 'idle' };
}

export function toggleMessageExportSelection(
  state: MessageExportSelectionState,
  id: string,
): MessageExportSelectionState {
  if (state.kind !== 'selecting' || !id) return state;
  const next = new Set(state.selectedIds);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return { kind: 'selecting', epoch: state.epoch, selectedIds: next };
}

export function clearMessageExportSelection(
  state: MessageExportSelectionState,
): MessageExportSelectionState {
  if (state.kind !== 'selecting' || state.selectedIds.size === 0) return state;
  return { kind: 'selecting', epoch: state.epoch, selectedIds: new Set() };
}

export function selectOrderedExportables<T>(
  orderedItems: readonly T[],
  selectedIds: ReadonlySet<string>,
  getId: (item: T) => string,
  isExportable: (item: T) => boolean,
): T[] {
  const target = selectedIds.size;
  if (target === 0 || orderedItems.length === 0) return [];
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of orderedItems) {
    const id = getId(item);
    if (!selectedIds.has(id) || seen.has(id) || !isExportable(item)) continue;
    seen.add(id);
    out.push(item);
    if (out.length === target) break;
  }
  return out;
}

export function countSelectedExportables<T>(
  orderedItems: readonly T[],
  selectedIds: ReadonlySet<string>,
  getId: (item: T) => string,
  isExportable: (item: T) => boolean,
): number {
  const target = selectedIds.size;
  if (target === 0 || orderedItems.length === 0) return 0;
  if (target === 1) {
    for (const item of orderedItems) {
      const id = getId(item);
      if (selectedIds.has(id) && isExportable(item)) return 1;
    }
    return 0;
  }
  let seen: Set<string> | undefined;
  let firstId: string | undefined;
  let count = 0;
  for (const item of orderedItems) {
    const id = getId(item);
    if (!selectedIds.has(id) || !isExportable(item)) continue;
    if (count === 0) {
      firstId = id;
      count = 1;
    } else if (seen) {
      if (seen.has(id)) continue;
      seen.add(id);
      count += 1;
    } else {
      if (id === firstId) continue;
      seen = new Set([firstId!, id]);
      count = 2;
    }
    if (count === target) break;
  }
  return count;
}
