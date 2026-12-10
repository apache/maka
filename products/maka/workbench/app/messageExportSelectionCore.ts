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

export interface MessageExportSelectionState {
  readonly active: boolean;
  readonly selectedIds: ReadonlySet<string>;
}

export interface ExportableHistoryRowLike {
  field: string;
  role: string;
  text: string;
  attachments?: readonly unknown[];
  totalBytes?: number;
}

export interface ExportableBotMessageLike {
  text: string;
}

export interface ExportableRoomMessageLike {
  deletedAt?: unknown;
  content: {
    text: string;
    attachments?: readonly unknown[];
  };
}

export function historySelectionId(rowId: string): string {
  return `row:${rowId}`;
}

export function botSelectionId(sequence: number): string {
  return `bot:${sequence}`;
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

export function isBotMessageExportable(message: ExportableBotMessageLike): boolean {
  return message.text.trim().length > 0;
}

export function isRoomMessageExportable(
  message: ExportableRoomMessageLike,
  options: { sending?: boolean } = {},
): boolean {
  if (options.sending || Boolean(message.deletedAt)) return false;
  return message.content.text.trim().length > 0 || (message.content.attachments?.length ?? 0) > 0;
}

export function createInitialMessageExportSelection(): MessageExportSelectionState {
  return { active: false, selectedIds: new Set() };
}

export function enterMessageExportSelection(initialId?: string): MessageExportSelectionState {
  const selectedIds = new Set<string>();
  const normalized = initialId?.trim();
  if (normalized) selectedIds.add(normalized);
  return { active: true, selectedIds };
}

export function exitMessageExportSelection(): MessageExportSelectionState {
  return { active: false, selectedIds: new Set() };
}

export function toggleMessageExportSelection(
  state: MessageExportSelectionState,
  id: string,
): MessageExportSelectionState {
  if (!state.active || !id) return state;
  const next = new Set(state.selectedIds);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  return { active: true, selectedIds: next };
}

export function clearMessageExportSelection(
  state: MessageExportSelectionState,
): MessageExportSelectionState {
  if (!state.active || state.selectedIds.size === 0) return state;
  return { active: true, selectedIds: new Set() };
}

export function selectOrderedExportables<T>(
  orderedItems: readonly T[],
  selectedIds: ReadonlySet<string>,
  getId: (item: T) => string,
  isExportable: (item: T) => boolean,
): T[] {
  if (selectedIds.size === 0 || orderedItems.length === 0) return [];
  const seen = new Set<string>();
  const out: T[] = [];
  for (const item of orderedItems) {
    const id = getId(item);
    if (!selectedIds.has(id) || seen.has(id) || !isExportable(item)) continue;
    seen.add(id);
    out.push(item);
  }
  return out;
}

export function countSelectedExportables<T>(
  orderedItems: readonly T[],
  selectedIds: ReadonlySet<string>,
  getId: (item: T) => string,
  isExportable: (item: T) => boolean,
): number {
  return selectOrderedExportables(orderedItems, selectedIds, getId, isExportable).length;
}
