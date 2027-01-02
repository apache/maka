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

import type { QuickBakaDraftInput } from '../../../packages/plugin-sdk/src/workbench-views.js';

/** How many entries the history may keep, the second the default. */
export const LIMITS = [20, 50, 100, 200] as const;
export type Limit = (typeof LIMITS)[number];
export const DEFAULT_LIMIT: Limit = 50;
export const PINNED_STORAGE_KEY = 'maka.clipboard-history.pinned';

/**
 * Dedicated total UTF-8 byte budget for persisted pinned entries inside nsh.Storage's
 * 5 MiB shared quota so pinned items cannot starve themes, shortcuts, or settings.
 */
export const MAX_PINNED_STORAGE_BYTES = 1024 * 1024;

export type PinBudgetCheck =
  | { readonly ok: true; readonly serialized: string; readonly bytes: number }
  | { readonly ok: false };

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

export function textEntryTitle(text: string): string {
  const limit = 200;
  // Whitespace can collapse across a slice boundary, so grow until the title is full.
  for (let end = limit; ; end *= 2) {
    const title = text.slice(0, end).replace(/\s+/g, ' ').trim();
    if (title.length >= limit || end >= text.length) return title.slice(0, limit);
  }
}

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

const utf8Encoder = new TextEncoder();
let idCounter = 0;

export function makeEntryId(copiedAt: number, change: number): string {
  idCounter += 1;
  return `${copiedAt}-${change}-${idCounter}`;
}

export function isPinned(entry: Pick<HistoryEntry, 'pinnedAt'>): boolean {
  return typeof entry.pinnedAt === 'number' && Number.isFinite(entry.pinnedAt);
}

export function sameEntry(a: HistoryEntry, b: HistoryEntry): boolean {
  return (
    a.format === b.format &&
    a.data === b.data &&
    a.paths.length === b.paths.length &&
    a.paths.every((path, index) => path === b.paths[index])
  );
}

function utf8Bytes(text: string): number {
  return utf8Encoder.encode(text).byteLength;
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

export function serializePinnedEntries(history: readonly HistoryEntry[]): string {
  return JSON.stringify(sortHistory(history).filter(isPinned));
}

export function checkPinnedBudget(
  entries: readonly HistoryEntry[],
  maxTotalBytes = MAX_PINNED_STORAGE_BYTES,
): PinBudgetCheck {
  const serialized = serializePinnedEntries(entries);
  const bytes = utf8Bytes(serialized);
  if (bytes > maxTotalBytes) {
    return { ok: false };
  }
  return { ok: true, serialized, bytes };
}

/** Bounds hydrated pinned entries to the total UTF-8 budget (newest pinned kept first). */
export function fitPinnedBudget(
  entries: readonly HistoryEntry[],
  maxTotalBytes = MAX_PINNED_STORAGE_BYTES,
): HistoryEntry[] {
  const kept: HistoryEntry[] = [];
  let used = 2; // "[]"
  for (const item of sortHistory(entries)) {
    if (!isPinned(item)) continue;
    const itemBytes = utf8Bytes(JSON.stringify(item));
    const separator = kept.length > 0 ? 1 : 0;
    if (used + separator + itemBytes > maxTotalBytes) continue;
    used += separator + itemBytes;
    kept.push(item);
  }
  return kept;
}

/**
 * Keeps all pinned entries intact without serializing on the hot path, and bounds
 * unpinned history by `limit` and `MAX_HISTORY_BYTES`.
 */
export function trimHistory(
  entries: readonly HistoryEntry[],
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
): HistoryEntry[] {
  const ordered = sortHistory(entries);
  const pinned: HistoryEntry[] = [];
  const unpinned: HistoryEntry[] = [];
  let unpinnedBytes = 0;
  for (const item of ordered) {
    if (isPinned(item)) {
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
  maxPinnedBytes = MAX_PINNED_STORAGE_BYTES,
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
  const remaining = history.filter((older) => !sameEntry(older, entry));
  // Only check serialized pinned budget when an already-pinned entry is refreshed.
  if (existing && isPinned(existing)) {
    if (!checkPinnedBudget([merged, ...remaining], maxPinnedBytes).ok) {
      merged = {
        ...existing,
        change: entry.change,
        copiedAt: entry.copiedAt,
      };
      if (!checkPinnedBudget([merged, ...remaining], maxPinnedBytes).ok) merged = existing;
    }
  }
  return trimHistory([merged, ...remaining], limit, maxBytes);
}

export function togglePin(
  history: readonly HistoryEntry[],
  id: string,
  now: number,
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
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
  return found ? trimHistory(updated, limit, maxBytes) : history;
}

/** Reverts a failed pin write only if the entry still holds the exact `pinnedAt` from that attempt. */
export function rollbackPin(
  history: readonly HistoryEntry[],
  id: string,
  expectedPinnedAt: number,
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
): readonly HistoryEntry[] {
  let changed = false;
  const updated = history.map((entry) => {
    if (entry.id !== id || entry.pinnedAt !== expectedPinnedAt) return entry;
    changed = true;
    const { pinnedAt: _removed, ...rest } = entry;
    return rest;
  });
  return changed ? trimHistory(updated, limit, maxBytes) : history;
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

function optionalNullableString(value: unknown): string | null | undefined {
  if (value === undefined || value === null || typeof value === 'string') return value;
  return undefined;
}

/**
 * Parses persisted pinned entries strictly; damaged JSON or invalid elements throw so later
 * edits do not silently overwrite damaged storage.
 */
export function parsePinnedEntries(stored: string | null): HistoryEntry[] {
  if (stored === null || stored.trim() === '') return [];
  const parsed: unknown = JSON.parse(stored);
  if (!Array.isArray(parsed)) {
    throw new Error('The saved pinned clipboard history is damaged.');
  }
  const entries: HistoryEntry[] = [];
  for (const raw of parsed) {
    if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
      throw new Error('The saved pinned clipboard history is damaged.');
    }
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
      throw new Error('The saved pinned clipboard history is damaged.');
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

/** Merges hydrated pinned entries with any live unpinned copies captured during startup. */
export function mergePinnedEntries(
  current: readonly HistoryEntry[],
  loaded: readonly HistoryEntry[],
  limit: Limit,
  maxBytes = MAX_HISTORY_BYTES,
): readonly HistoryEntry[] {
  if (loaded.length === 0) return current;
  const next = [...current];
  for (const item of loaded) {
    const matchIndex = next.findIndex((existing) => sameEntry(existing, item));
    if (matchIndex >= 0) {
      const existing = next[matchIndex]!;
      if (!isPinned(existing)) {
        next[matchIndex] = { ...existing, pinnedAt: item.pinnedAt };
      }
      continue;
    }
    next.push(item);
  }
  return trimHistory(next, limit, maxBytes);
}

function decodeBase64(input: string): Uint8Array | null {
  const cleaned = input.replace(/\s+/g, '');
  if (cleaned.length === 0) return null;
  try {
    const binary = atob(cleaned);
    if (binary.length === 0) return null;
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  } catch {
    return null;
  }
}

/** Lightweight hot-path predicate for UI menu availability without base64 decoding. */
export function canSendEntryToBaka(entry: HistoryEntry): boolean {
  if (entry.paths.length > 0) return true;
  if (entry.format === TEXT_FORMAT) return entry.data.trim().length > 0;
  return Object.hasOwn(BINARY_MIME_FORMATS, entry.format) && entry.data.length > 0;
}

export function bakaPayloadForEntry(entry: HistoryEntry): QuickBakaDraftInput | null {
  if (entry.paths.length > 0) {
    return { kind: 'files', paths: [...entry.paths] };
  }
  if (entry.format === TEXT_FORMAT) {
    return entry.data.trim().length > 0 ? { kind: 'text', text: entry.data } : null;
  }
  const binaryFormat = Object.hasOwn(BINARY_MIME_FORMATS, entry.format)
    ? BINARY_MIME_FORMATS[entry.format]
    : undefined;
  if (!binaryFormat) return null;
  const data = decodeBase64(entry.data);
  if (!data) return null;
  return { kind: 'binary', name: binaryFormat.name, mime: binaryFormat.mime, data };
}
