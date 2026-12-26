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

import type { HistoryField, HistoryRowAddress } from '../../../../packages/plugin-sdk/src/index.js';

export type ConversationReadingMode = 'chat' | 'trajectory';

export type ConversationReadingPosition = {
  kind: 'conversation';
  reading: ConversationReadingMode;
  anchor: {
    position: HistoryRowAddress;
    field: HistoryField;
  };
  entryKey: string | null;
  turnKey: string | null;
  offset: number;
  fragmentOffset: number;
  nearTail: boolean;
};

export type RoomReadingPosition = {
  kind: 'room';
  messageId: string;
  offset: number;
  nearTail: boolean;
};

export type SessionReadingPosition = ConversationReadingPosition | RoomReadingPosition;

export type ScrollPositionStorage = {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
  removeItem(key: string): Promise<void>;
};

export const DEFAULT_SCROLL_POSITION_KEY_PREFIX = 'maka.workbench.sessionScrollPosition.v1.';

function roundOffset(value: number): number {
  return Math.round(value * 100) / 100;
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

function isNonNegativeSafeInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

function parseStringArray(raw: unknown): string[] | null {
  if (!Array.isArray(raw)) return null;
  const items: string[] = [];
  for (const item of raw) {
    if (typeof item !== 'string') return null;
    items.push(item);
  }
  return items;
}

function sameStringArray(left: readonly string[], right: readonly string[]): boolean {
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    if (left[i] !== right[i]) return false;
  }
  return true;
}

function parseHistoryRowAddress(raw: unknown): HistoryRowAddress | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const record = raw as Record<string, unknown>;
  switch (record.kind) {
    case 'live':
      if (
        !isNonNegativeSafeInteger(record.sequence) ||
        typeof record.fact !== 'string' ||
        record.fact.length === 0 ||
        !isNonNegativeSafeInteger(record.itemIndex)
      )
        return null;
      return {
        kind: 'live',
        sequence: record.sequence,
        fact: record.fact,
        itemIndex: record.itemIndex,
      };
    case 'snapshot': {
      const path = parseStringArray(record.path);
      if (
        !path ||
        typeof record.snapshot !== 'string' ||
        !isNonNegativeSafeInteger(record.sequence) ||
        typeof record.fact !== 'string' ||
        record.fact.length === 0 ||
        !isNonNegativeSafeInteger(record.itemIndex)
      )
        return null;
      return {
        kind: 'snapshot',
        path,
        snapshot: record.snapshot,
        sequence: record.sequence,
        fact: record.fact,
        itemIndex: record.itemIndex,
      };
    }
    case 'imported': {
      const path = parseStringArray(record.path);
      if (
        !path ||
        typeof record.snapshot !== 'string' ||
        !isNonNegativeSafeInteger(record.messageOrdinal) ||
        !isNonNegativeSafeInteger(record.partOrdinal)
      )
        return null;
      return {
        kind: 'imported',
        path,
        snapshot: record.snapshot,
        messageOrdinal: record.messageOrdinal,
        partOrdinal: record.partOrdinal,
      };
    }
    default:
      return null;
  }
}

function sameHistoryRowAddress(left: HistoryRowAddress, right: HistoryRowAddress): boolean {
  if (left.kind !== right.kind) return false;
  if (left.kind === 'live' && right.kind === 'live') {
    return (
      left.sequence === right.sequence &&
      left.fact === right.fact &&
      left.itemIndex === right.itemIndex
    );
  }
  if (left.kind === 'snapshot' && right.kind === 'snapshot') {
    return (
      left.snapshot === right.snapshot &&
      left.sequence === right.sequence &&
      left.fact === right.fact &&
      left.itemIndex === right.itemIndex &&
      sameStringArray(left.path, right.path)
    );
  }
  if (left.kind === 'imported' && right.kind === 'imported') {
    return (
      left.snapshot === right.snapshot &&
      left.messageOrdinal === right.messageOrdinal &&
      left.partOrdinal === right.partOrdinal &&
      sameStringArray(left.path, right.path)
    );
  }
  return false;
}

export function parseSessionReadingPosition(raw: unknown): SessionReadingPosition | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const record = raw as Record<string, unknown>;
  if (record.kind === 'conversation') {
    const reading =
      record.reading === 'trajectory' ? 'trajectory' : record.reading === 'chat' ? 'chat' : null;
    if (!reading) return null;
    const anchor = record.anchor as Record<string, unknown> | undefined;
    if (!anchor || typeof anchor !== 'object' || Array.isArray(anchor)) return null;
    const position = parseHistoryRowAddress(anchor.position);
    const field = anchor.field;
    if (!position || (field !== 'body' && field !== 'thinking')) return null;
    const entryKey =
      record.entryKey === null ||
      (typeof record.entryKey === 'string' && record.entryKey.length > 0)
        ? record.entryKey
        : null;
    const turnKey =
      record.turnKey === null || (typeof record.turnKey === 'string' && record.turnKey.length > 0)
        ? record.turnKey
        : null;
    const fragmentOffset = record.fragmentOffset ?? 0;
    if (
      !isFiniteNumber(record.offset) ||
      !isNonNegativeSafeInteger(fragmentOffset) ||
      typeof record.nearTail !== 'boolean'
    )
      return null;
    return {
      kind: 'conversation',
      reading,
      anchor: { position, field },
      entryKey,
      turnKey,
      offset: roundOffset(record.offset),
      fragmentOffset,
      nearTail: record.nearTail,
    };
  }
  if (record.kind === 'room') {
    if (
      typeof record.messageId !== 'string' ||
      record.messageId.length === 0 ||
      !isFiniteNumber(record.offset) ||
      typeof record.nearTail !== 'boolean'
    ) {
      return null;
    }
    return {
      kind: 'room',
      messageId: record.messageId,
      offset: roundOffset(record.offset),
      nearTail: record.nearTail,
    };
  }
  return null;
}

export function sameSessionReadingPosition(
  left: SessionReadingPosition | null | undefined,
  right: SessionReadingPosition | null | undefined,
): boolean {
  if (!left || !right) return left === right;
  if (left.kind !== right.kind) return false;
  if (left.kind === 'conversation' && right.kind === 'conversation') {
    return (
      left.reading === right.reading &&
      left.entryKey === right.entryKey &&
      left.turnKey === right.turnKey &&
      left.offset === right.offset &&
      left.fragmentOffset === right.fragmentOffset &&
      left.nearTail === right.nearTail &&
      left.anchor.field === right.anchor.field &&
      sameHistoryRowAddress(left.anchor.position, right.anchor.position)
    );
  }
  if (left.kind === 'room' && right.kind === 'room') {
    return (
      left.messageId === right.messageId &&
      left.offset === right.offset &&
      left.nearTail === right.nearTail
    );
  }
  return false;
}

export function normalizeReadingPosition(position: SessionReadingPosition): SessionReadingPosition {
  return {
    ...position,
    offset: roundOffset(position.offset),
  };
}

function errorTextOf(reason: unknown): string {
  if (typeof reason === 'string') return reason;
  if (reason instanceof Error) return reason.message;
  if (reason && typeof reason === 'object' && 'message' in reason) {
    const message = (reason as { message?: unknown }).message;
    if (typeof message === 'string') return message;
  }
  return '';
}

export function isMissingHistoryAnchorError(reason: unknown): boolean {
  const message = errorTextOf(reason);
  return (
    message.includes('agent_history_source_missing') ||
    message.includes('agent_history_live_source_missing') ||
    message.includes('agent_history_field_invalid') ||
    message.includes('agent_history_display_field_missing') ||
    message.includes('agent_cursor_invalid') ||
    message.includes('invalid history read') ||
    message.includes('invalid event transition:') ||
    message.includes('Room message is outside the history cut')
  );
}

export function isTransientHistoryReadError(reason: unknown): boolean {
  if (
    typeof reason === 'object' &&
    reason !== null &&
    (reason as { name?: unknown }).name === 'HostOfflineError'
  ) {
    return true;
  }
  const message = errorTextOf(reason);
  return (
    message.includes('agent_history_cancelled') || /Root '[^']+' is disconnected/.test(message)
  );
}

type PendingWrite = { kind: 'set'; value: SessionReadingPosition } | { kind: 'remove' };

export function createSessionScrollPositionStore(
  storage: ScrollPositionStorage | null = null,
  options?: { keyPrefix?: string },
) {
  const keyPrefix = options?.keyPrefix ?? DEFAULT_SCROLL_POSITION_KEY_PREFIX;
  const cache = new Map<string, SessionReadingPosition | null>();
  const generations = new Map<string, number>();
  const inflightLoads = new Map<string, Promise<SessionReadingPosition | null>>();
  const queuedWrites = new Map<string, PendingWrite>();
  const activeWrites = new Map<string, Promise<void>>();
  const dirtySessions = new Set<string>();

  const storageKey = (sessionId: string) => keyPrefix + sessionId;
  const bumpGeneration = (sessionId: string) => {
    const next = (generations.get(sessionId) ?? 0) + 1;
    generations.set(sessionId, next);
    return next;
  };

  const enqueueWrite = (sessionId: string, op: PendingWrite) => {
    if (!storage) return;
    queuedWrites.set(sessionId, op);
    if (activeWrites.has(sessionId)) return;
    const task = Promise.resolve().then(async () => {
      try {
        for (;;) {
          const next = queuedWrites.get(sessionId);
          if (!next) {
            if (activeWrites.get(sessionId) === task) activeWrites.delete(sessionId);
            break;
          }
          queuedWrites.delete(sessionId);
          try {
            if (next.kind === 'set') {
              await storage.setItem(storageKey(sessionId), JSON.stringify(next.value));
            } else {
              await storage.removeItem(storageKey(sessionId));
            }
            dirtySessions.delete(sessionId);
          } catch {
            dirtySessions.add(sessionId);
            continue;
          }
        }
      } finally {
        if (activeWrites.get(sessionId) === task) activeWrites.delete(sessionId);
      }
    });
    activeWrites.set(sessionId, task);
  };

  const load = async (sessionId: string): Promise<SessionReadingPosition | null> => {
    if (!sessionId) return null;
    if (
      !storage ||
      activeWrites.has(sessionId) ||
      queuedWrites.has(sessionId) ||
      dirtySessions.has(sessionId)
    ) {
      return cache.get(sessionId) ?? null;
    }
    const existing = inflightLoads.get(sessionId);
    if (existing) return existing;
    const generation = generations.get(sessionId) ?? 0;
    const pending = storage
      .getItem(storageKey(sessionId))
      .then((raw) => {
        if ((generations.get(sessionId) ?? 0) !== generation) {
          return cache.get(sessionId) ?? null;
        }
        let parsed: SessionReadingPosition | null = null;
        if (raw) {
          try {
            parsed = parseSessionReadingPosition(JSON.parse(raw));
          } catch {
            parsed = null;
          }
        }
        cache.set(sessionId, parsed);
        return parsed;
      })
      .catch(() => cache.get(sessionId) ?? null)
      .finally(() => {
        if (inflightLoads.get(sessionId) === pending) inflightLoads.delete(sessionId);
      });
    inflightLoads.set(sessionId, pending);
    return pending;
  };

  return {
    whenIdle: async (): Promise<void> => {
      while (activeWrites.size > 0) {
        await Promise.all([...activeWrites.values()]);
      }
    },
    peek(sessionId: string): SessionReadingPosition | null {
      return cache.get(sessionId) ?? null;
    },
    isKnown(sessionId: string): boolean {
      return !storage || cache.has(sessionId);
    },
    peekConversation(sessionId: string): ConversationReadingPosition | null {
      const value = cache.get(sessionId);
      return value?.kind === 'conversation' ? value : null;
    },
    peekRoom(sessionId: string): RoomReadingPosition | null {
      const value = cache.get(sessionId);
      return value?.kind === 'room' ? value : null;
    },
    load,
    async loadConversation(sessionId: string): Promise<ConversationReadingPosition | null> {
      const value = await load(sessionId);
      return value?.kind === 'conversation' ? value : null;
    },
    async loadRoom(sessionId: string): Promise<RoomReadingPosition | null> {
      const value = await load(sessionId);
      return value?.kind === 'room' ? value : null;
    },
    set(sessionId: string, next: SessionReadingPosition): boolean {
      if (!sessionId) return false;
      const normalized = normalizeReadingPosition(next);
      const current = cache.get(sessionId);
      if (sameSessionReadingPosition(current, normalized)) return false;
      bumpGeneration(sessionId);
      cache.set(sessionId, normalized);
      enqueueWrite(sessionId, { kind: 'set', value: normalized });
      return true;
    },
    clear(sessionId: string): boolean {
      if (!sessionId) return false;
      if (cache.has(sessionId) && cache.get(sessionId) === null) return false;
      bumpGeneration(sessionId);
      cache.set(sessionId, null);
      enqueueWrite(sessionId, { kind: 'remove' });
      return true;
    },
  };
}

export function needsPrefixFillForRestore(
  saved: ConversationReadingPosition,
  lookup: {
    indexOfEntryKey(entryKey: string): number;
    fragmentOffsetAt(index: number): number | undefined;
  },
  hasOlderPage: boolean,
): boolean {
  if (!hasOlderPage || saved.entryKey === null) return false;
  const exact = lookup.indexOfEntryKey(saved.entryKey);
  if (exact < 0) return false;
  const loadedFragmentOffset = lookup.fragmentOffsetAt(exact);
  return loadedFragmentOffset !== undefined && loadedFragmentOffset > saved.fragmentOffset;
}

export function resolveConversationRestoreTarget(
  saved: ConversationReadingPosition,
  lookup: {
    indexOfEntryKey(entryKey: string): number;
    fragmentOffsetAt?(index: number): number | undefined;
    indexOfAnchor(position: HistoryRowAddress): number;
    indexOfTurnKey(turnKey: string): number;
  },
  options?: { allowTurnFallback?: boolean },
): { index: number; offset: number } | null {
  if (saved.entryKey !== null) {
    const exact = lookup.indexOfEntryKey(saved.entryKey);
    if (exact >= 0) {
      const loadedFragmentOffset = lookup.fragmentOffsetAt?.(exact);
      const sameFragmentStart =
        loadedFragmentOffset === undefined || loadedFragmentOffset === saved.fragmentOffset;
      return { index: exact, offset: sameFragmentStart ? saved.offset : 0 };
    }
  }
  const byAnchor = lookup.indexOfAnchor(saved.anchor.position);
  if (byAnchor >= 0) return { index: byAnchor, offset: 0 };
  if (options?.allowTurnFallback !== false && saved.turnKey !== null) {
    const byTurn = lookup.indexOfTurnKey(saved.turnKey);
    if (byTurn >= 0) return { index: byTurn, offset: 0 };
  }
  return null;
}

export function captureRoomReadingPosition(
  messageIds: readonly string[],
  rowOffsets: ReadonlyMap<string, number>,
  scrollY: number,
  contentPaddingTop: number,
  nearTail: boolean,
): RoomReadingPosition | null {
  if (!Number.isFinite(scrollY) || messageIds.length === 0) return null;
  let chosenId: string | null = null;
  let chosenTop = 0;
  let firstId: string | null = null;
  let firstTop = 0;
  for (const id of messageIds) {
    const rowY = rowOffsets.get(id);
    if (rowY === undefined || !Number.isFinite(rowY)) continue;
    const top = rowY + contentPaddingTop;
    if (firstId === null) {
      firstId = id;
      firstTop = top;
    }
    if (top <= scrollY + 1) {
      chosenId = id;
      chosenTop = top;
    } else if (chosenId !== null) {
      break;
    }
  }
  const messageId = chosenId ?? firstId;
  if (messageId === null) return null;
  const anchorTop = chosenId !== null ? chosenTop : firstTop;
  return {
    kind: 'room',
    messageId,
    offset: roundOffset(scrollY - anchorTop),
    nearTail,
  };
}

export function computeRoomRestoreScrollY(
  rowY: number,
  contentPaddingTop: number,
  offset: number,
): number {
  return Math.max(0, rowY + contentPaddingTop + offset);
}
