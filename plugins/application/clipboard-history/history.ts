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

/** How many entries the history may keep, the second the default. */
export const LIMITS = [20, 50, 100, 200] as const;
export type Limit = (typeof LIMITS)[number];
export const DEFAULT_LIMIT: Limit = 50;
export const PINNED_STORAGE_KEY = 'maka.clipboard-history.pinned';

/**
 * Dedicated pinned storage budget inside nsh.Storage's 5 MiB shared quota so pinned
 * clipboard items can never starve themes, shortcuts, quick library, or settings.
 */
const MAX_PINNED_ENTRIES = 50;
const MAX_PINNED_ENTRY_BYTES = 512 * 1024;
const MAX_PINNED_STORAGE_BYTES = 1024 * 1024;

export interface PinnedBudget {
  readonly maxEntries: number;
  readonly maxEntryBytes: number;
  readonly maxTotalBytes: number;
}

export const DEFAULT_PINNED_BUDGET: PinnedBudget = {
  maxEntries: MAX_PINNED_ENTRIES,
  maxEntryBytes: MAX_PINNED_ENTRY_BYTES,
  maxTotalBytes: MAX_PINNED_STORAGE_BYTES,
};

export type PinBudgetError = 'count' | 'entry_too_large' | 'total_too_large';

export type PinBudgetCheck =
  | { readonly ok: true; readonly serialized: string; readonly bytes: number }
  | { readonly ok: false; readonly reason: PinBudgetError };

export type PinnedTombstones = {
  readonly ids: ReadonlySet<string>;
  readonly entries: readonly HistoryEntry[];
};

export type HistoryEntry = {
  id: string;
  change: number;
  copiedAt: number;
  pinnedAt?: number | undefined;
  preview?: string | null;
  dimensions?: string | null;
  format: string;
  data: string;
  paths: string[];
  thumbnail?: string | null;
};

export const TEXT_FORMAT = 'public.utf8-plain-text';
export const PDF_FORMAT = 'com.adobe.pdf';
const MAX_HISTORY_BYTES = 64 * 1024 * 1024;

const BINARY_MIME_FORMATS: Readonly<
  Record<string, { readonly name: string; readonly mime: string }>
> = {
  [PDF_FORMAT]: { name: 'clipboard.pdf', mime: 'application/pdf' },
  'public.png': { name: 'clipboard-image.png', mime: 'image/png' },
  'public.jpeg': { name: 'clipboard-image.jpg', mime: 'image/jpeg' },
  'com.compuserve.gif': { name: 'clipboard-image.gif', mime: 'image/gif' },
  'org.webmproject.webp': { name: 'clipboard-image.webp', mime: 'image/webp' },
  'public.heic': { name: 'clipboard-image.heic', mime: 'image/heic' },
  'public.heif': { name: 'clipboard-image.heif', mime: 'image/heif' },
  'com.microsoft.bmp': { name: 'clipboard-image.bmp', mime: 'image/bmp' },
  'public.tiff': { name: 'clipboard-image.tiff', mime: 'image/tiff' },
};

let idCounter = 0;

export function makeEntryId(copiedAt: number, change: number): string {
  idCounter += 1;
  return `${copiedAt}-${change}-${idCounter}`;
}

export function isPinned(entry: Pick<HistoryEntry, 'pinnedAt'>): boolean {
  return typeof entry.pinnedAt === 'number' && Number.isFinite(entry.pinnedAt);
}

function sameEntry(a: HistoryEntry, b: HistoryEntry): boolean {
  return (
    a.format === b.format &&
    a.data === b.data &&
    a.paths.length === b.paths.length &&
    a.paths.every((path, index) => path === b.paths[index])
  );
}

/** Exact UTF-8 byte length matching nsh.Storage quota accounting without allocating buffers. */
export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
      const next = text.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function entryBytes(item: HistoryEntry): number {
  return (
    item.data.length * (item.format === TEXT_FORMAT ? 2 : 1) +
    (item.thumbnail?.length ?? 0) +
    (item.preview?.length ?? 0) +
    item.paths.reduce((sum, path) => sum + 2 * path.length, 0)
  );
}

function sortHistory(entries: readonly HistoryEntry[]): HistoryEntry[] {
  return [...entries].sort((left, right) => {
    const leftPinned = isPinned(left);
    const rightPinned = isPinned(right);
    if (leftPinned !== rightPinned) return leftPinned ? -1 : 1;
    if (leftPinned && rightPinned) {
      return (
        right.pinnedAt! - left.pinnedAt! ||
        right.copiedAt - left.copiedAt ||
        right.change - left.change
      );
    }
    return right.copiedAt - left.copiedAt || right.change - left.change;
  });
}

export function checkPinnedBudget(
  entries: readonly HistoryEntry[],
  candidateId?: string,
  budget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): PinBudgetCheck {
  const pinned = sortHistory(entries).filter(isPinned);
  if (pinned.length > budget.maxEntries) {
    return { ok: false, reason: 'count' };
  }
  if (candidateId !== undefined) {
    const candidate = pinned.find((item) => item.id === candidateId);
    if (candidate && utf8ByteLength(JSON.stringify(candidate)) > budget.maxEntryBytes) {
      return { ok: false, reason: 'entry_too_large' };
    }
  }
  const serialized = JSON.stringify(pinned);
  const bytes = utf8ByteLength(serialized);
  if (bytes > budget.maxTotalBytes) {
    return { ok: false, reason: 'total_too_large' };
  }
  return { ok: true, serialized, bytes };
}

/**
 * Bounds unpinned history by `limit` and `MAX_HISTORY_BYTES` while keeping pinned entries
 * protected from automatic unpinned eviction and bounded by their own explicit storage budget.
 */
export function trimHistory(
  entries: readonly HistoryEntry[],
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
  pinnedBudget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): HistoryEntry[] {
  const ordered = sortHistory(entries);
  const pinned: HistoryEntry[] = [];
  const unpinned: HistoryEntry[] = [];
  let pinnedBytes = 2; // "[]"
  let unpinnedBytes = 0;
  for (const item of ordered) {
    if (isPinned(item)) {
      if (pinned.length >= pinnedBudget.maxEntries) continue;
      const itemBytes = utf8ByteLength(JSON.stringify(item));
      if (itemBytes > pinnedBudget.maxEntryBytes) continue;
      const separator = pinned.length > 0 ? 1 : 0;
      if (pinnedBytes + separator + itemBytes > pinnedBudget.maxTotalBytes) continue;
      pinnedBytes += separator + itemBytes;
      pinned.push(item);
      continue;
    }
    unpinnedBytes += entryBytes(item);
    if (unpinnedBytes > maxBytes || unpinned.length === limit) break;
    unpinned.push(item);
  }
  return [...pinned, ...unpinned];
}

export function touchesPinnedEntry(history: readonly HistoryEntry[], entry: HistoryEntry): boolean {
  return history.some((older) => isPinned(older) && sameEntry(older, entry));
}

/** Adds or refreshes an entry while preserving pin state across deduplicated copies. */
export function remember(
  history: readonly HistoryEntry[],
  entry: HistoryEntry,
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
  pinnedBudget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): readonly HistoryEntry[] {
  const existing = history.find((older) => sameEntry(older, entry));
  let merged: HistoryEntry = existing
    ? {
        ...entry,
        id: existing.id,
        ...(isPinned(existing) ? { pinnedAt: existing.pinnedAt } : {}),
        preview: entry.preview ?? existing.preview,
        thumbnail: entry.thumbnail ?? existing.thumbnail,
        dimensions: entry.dimensions ?? existing.dimensions,
      }
    : entry;
  // Never let larger fresh preview/thumbnail metadata push an already-pinned item over budget.
  if (existing && isPinned(existing)) {
    const candidate = [merged, ...history.filter((older) => !sameEntry(older, entry))];
    if (!checkPinnedBudget(candidate, merged.id, pinnedBudget).ok) {
      merged = {
        ...existing,
        change: entry.change,
        copiedAt: entry.copiedAt,
      };
    }
  }
  const remaining = history.filter((older) => !sameEntry(older, entry));
  return trimHistory([merged, ...remaining], limit, maxBytes, pinnedBudget);
}

export function togglePin(
  history: readonly HistoryEntry[],
  id: string,
  now: number,
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
  pinnedBudget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): readonly HistoryEntry[] {
  let found = false;
  const updated = history.map((entry) => {
    if (entry.id !== id) return entry;
    found = true;
    if (isPinned(entry)) {
      const { pinnedAt: _removed, ...rest } = entry;
      return rest;
    }
    return { ...entry, pinnedAt: now };
  });
  return found ? trimHistory(updated, limit, maxBytes, pinnedBudget) : history;
}

/** Reverts a failed pin write only if the entry still holds the exact `pinnedAt` from that attempt. */
export function rollbackPin(
  history: readonly HistoryEntry[],
  id: string,
  expectedPinnedAt: number,
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
  pinnedBudget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): readonly HistoryEntry[] {
  let changed = false;
  const updated = history.map((entry) => {
    if (entry.id !== id || entry.pinnedAt !== expectedPinnedAt) return entry;
    changed = true;
    const { pinnedAt: _removed, ...rest } = entry;
    return rest;
  });
  return changed ? trimHistory(updated, limit, maxBytes, pinnedBudget) : history;
}

export function deleteEntry(history: readonly HistoryEntry[], id: string): readonly HistoryEntry[] {
  const next = history.filter((entry) => entry.id !== id);
  return next.length === history.length ? history : next;
}

/** Clears transient unpinned history while preserving user-pinned entries. */
export function clearUnpinned(history: readonly HistoryEntry[]): readonly HistoryEntry[] {
  const next = history.filter(isPinned);
  return next.length === history.length ? history : next;
}

export function serializePinnedEntries(history: readonly HistoryEntry[]): string {
  return JSON.stringify(sortHistory(history).filter(isPinned));
}

function optionalNullableString(value: unknown): string | null | undefined {
  if (value === undefined || value === null || typeof value === 'string') return value;
  return undefined;
}

/** Parses persisted pinned entries; damaged non-array storage throws so edits do not overwrite it silently. */
export function parsePinnedEntries(stored: string | null): HistoryEntry[] {
  if (stored === null || stored.trim() === '') return [];
  const parsed: unknown = JSON.parse(stored);
  if (!Array.isArray(parsed)) {
    throw new Error('The saved pinned clipboard history is damaged.');
  }
  const entries: HistoryEntry[] = [];
  for (const raw of parsed) {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) continue;
    const item = raw as Record<string, unknown>;
    if (
      typeof item.format !== 'string' ||
      typeof item.data !== 'string' ||
      !Array.isArray(item.paths) ||
      !item.paths.every((p) => typeof p === 'string') ||
      typeof item.copiedAt !== 'number' ||
      !Number.isFinite(item.copiedAt) ||
      typeof item.pinnedAt !== 'number' ||
      !Number.isFinite(item.pinnedAt)
    ) {
      continue;
    }
    const change =
      typeof item.change === 'number' && Number.isFinite(item.change) ? item.change : 0;
    const id =
      typeof item.id === 'string' && item.id.trim().length > 0
        ? item.id
        : makeEntryId(item.copiedAt, change);
    const entry: HistoryEntry = {
      id,
      change,
      copiedAt: item.copiedAt,
      pinnedAt: item.pinnedAt,
      format: item.format,
      data: item.data,
      paths: [...item.paths],
      preview: optionalNullableString(item.preview),
      dimensions: optionalNullableString(item.dimensions),
      thumbnail: optionalNullableString(item.thumbnail),
    };
    if (!entries.some((seen) => sameEntry(seen, entry))) {
      entries.push(entry);
    }
  }
  return sortHistory(entries);
}

const EMPTY_TOMBSTONES: PinnedTombstones = { ids: new Set(), entries: [] };

function isTombstoned(item: HistoryEntry, tombstones: PinnedTombstones): boolean {
  return (
    tombstones.ids.has(item.id) || tombstones.entries.some((removed) => sameEntry(removed, item))
  );
}

/**
 * Merges asynchronously loaded pinned entries with live in-memory history while respecting
 * entries deleted or unpinned before storage finished loading (matched by both id and content).
 */
export function mergePinnedEntries(
  current: readonly HistoryEntry[],
  loaded: readonly HistoryEntry[],
  limit: Limit,
  tombstones: PinnedTombstones = EMPTY_TOMBSTONES,
  maxBytes = MAX_HISTORY_BYTES,
  pinnedBudget: PinnedBudget = DEFAULT_PINNED_BUDGET,
): readonly HistoryEntry[] {
  if (loaded.length === 0) return current;
  const next = [...current];
  for (const item of loaded) {
    if (isTombstoned(item, tombstones)) continue;
    const matchIndex = next.findIndex((existing) => sameEntry(existing, item));
    if (matchIndex >= 0) {
      const existing = next[matchIndex]!;
      if (!isPinned(existing) && !isTombstoned(existing, tombstones)) {
        next[matchIndex] = { ...existing, pinnedAt: item.pinnedAt };
      }
      continue;
    }
    next.push(item);
  }
  return trimHistory(next, limit, maxBytes, pinnedBudget);
}

const BASE64_TABLE = new Int16Array(128).fill(-1);
{
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  for (let i = 0; i < alphabet.length; i += 1) {
    BASE64_TABLE[alphabet.charCodeAt(i)] = i;
  }
}

export function decodeBase64(input: string): Uint8Array | null {
  const cleaned = input.replace(/\s+/g, '');
  if (cleaned.length === 0 || cleaned.length % 4 !== 0) return null;
  let padding = 0;
  if (cleaned.endsWith('==')) padding = 2;
  else if (cleaned.endsWith('=')) padding = 1;
  const outputLength = (cleaned.length / 4) * 3 - padding;
  if (outputLength <= 0) return null;
  const out = new Uint8Array(outputLength);
  let outIndex = 0;
  for (let i = 0; i < cleaned.length; i += 4) {
    const c0 = cleaned.charCodeAt(i);
    const c1 = cleaned.charCodeAt(i + 1);
    const c2 = cleaned.charCodeAt(i + 2);
    const c3 = cleaned.charCodeAt(i + 3);
    const isLast = i + 4 === cleaned.length;
    const v0 = c0 < 128 ? BASE64_TABLE[c0]! : -1;
    const v1 = c1 < 128 ? BASE64_TABLE[c1]! : -1;
    const v2 = c2 === 61 && isLast && padding === 2 ? 0 : c2 < 128 ? BASE64_TABLE[c2]! : -1;
    const v3 = c3 === 61 && isLast && padding >= 1 ? 0 : c3 < 128 ? BASE64_TABLE[c3]! : -1;
    if (v0 < 0 || v1 < 0 || v2 < 0 || v3 < 0) return null;
    const triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
    out[outIndex++] = (triple >> 16) & 0xff;
    if (outIndex < outputLength) out[outIndex++] = (triple >> 8) & 0xff;
    if (outIndex < outputLength) out[outIndex++] = triple & 0xff;
  }
  return out;
}

export type BotClipboardPayload =
  | { readonly kind: 'text'; readonly text: string }
  | { readonly kind: 'files'; readonly paths: readonly string[] }
  | {
      readonly kind: 'binary';
      readonly name: string;
      readonly mime: string;
      readonly data: Uint8Array;
    };

/** Lightweight hot-path predicate for UI menu availability without base64 decoding. */
export function canSendEntryToBot(entry: HistoryEntry): boolean {
  if (entry.paths.length > 0) return true;
  if (entry.format === TEXT_FORMAT) return entry.data.trim().length > 0;
  return Object.hasOwn(BINARY_MIME_FORMATS, entry.format) && entry.data.length > 0;
}

export function botPayloadForEntry(entry: HistoryEntry): BotClipboardPayload | null {
  if (entry.paths.length > 0) {
    return { kind: 'files', paths: [...entry.paths] };
  }
  if (entry.format === TEXT_FORMAT) {
    const trimmed = entry.data.trim();
    return trimmed.length > 0 ? { kind: 'text', text: trimmed } : null;
  }
  const binaryFormat = Object.hasOwn(BINARY_MIME_FORMATS, entry.format)
    ? BINARY_MIME_FORMATS[entry.format]
    : undefined;
  if (!binaryFormat) return null;
  const data = decodeBase64(entry.data);
  if (!data) return null;
  return { kind: 'binary', name: binaryFormat.name, mime: binaryFormat.mime, data };
}
