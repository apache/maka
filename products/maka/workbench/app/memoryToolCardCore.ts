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

import { formatExpiryDate } from './memorySettingsCore.ts';

export const manageMemoryKey = 'maka.agent.Agent@1/manageMemory';

export type ManageMemoryAction = 'add' | 'update' | 'delete' | 'list';

export interface ManageMemoryArgs {
  readonly action: ManageMemoryAction;
  readonly id?: string;
  readonly content?: string;
  readonly pinned?: boolean;
  readonly expiresInDays?: number;
  readonly expiresDate?: string;
  readonly clearExpiry: boolean;
  readonly pinnedOnly: boolean;
  readonly query?: string;
  readonly limit?: number;
}

export interface ManageMemoryCounts {
  readonly pinned: number;
  readonly maxPinned: number;
  readonly hot: number;
  readonly total: number;
}

export interface ManageMemoryEntry {
  readonly id: string;
  readonly content: string;
  readonly pinned: boolean;
  readonly source: 'user' | 'baka';
  readonly createdAt: number;
  readonly expiresAt?: number;
}

export interface ManageMemoryResult {
  readonly ok: boolean;
  readonly id?: string;
  readonly pinned?: boolean;
  readonly expiresAt?: number;
  readonly counts: ManageMemoryCounts;
  readonly entries?: readonly ManageMemoryEntry[];
}

export interface ManageMemoryLabels {
  readonly add: string;
  readonly update: string;
  readonly delete: string;
  readonly list: string;
  readonly pinned: string;
  readonly unpinned: string;
  readonly pinnedOnly: string;
  readonly expirationCleared: string;
  expiresDate(date: string): string;
  expiredDate(date: string): string;
  expiresInDays(count: number): string;
  memoriesCount(count: number): string;
  pinnedCount(count: number): string;
  activeCount(count: number): string;
  pinnedRatio(pinned: number, max: number): string;
  showingOf(shown: number, total: number): string;
}

export interface ManageMemorySummary {
  readonly actionLabel: string;
  readonly pinnedBadge: boolean;
  readonly detail: string;
  readonly fullText: string;
}

const asRecord = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;

const nonEmpty = (value: unknown): string | undefined =>
  typeof value === 'string' && value.trim() ? value.trim() : undefined;

const nonNegInt = (value: unknown): number | undefined =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined;

export function shortMemoryId(id: string): string {
  const trimmed = id.trim();
  if (!trimmed) return '';
  if (trimmed.startsWith('m_')) {
    return `m_${Array.from(trimmed.slice(2)).slice(0, 8).join('')}`;
  }
  const clean = Array.from(trimmed)
    .filter((ch) => ch !== '-')
    .slice(0, 8)
    .join('');
  return clean ? `m_${clean}` : trimmed;
}

export function previewMemoryLine(content: string, maxChars = 72): string {
  const collapsed = content.replace(/\s+/g, ' ').trim();
  if (!collapsed) return '';
  const chars = Array.from(collapsed);
  return chars.length > maxChars ? `${chars.slice(0, maxChars).join('')}…` : collapsed;
}

function isAction(value: unknown): value is ManageMemoryAction {
  return value === 'add' || value === 'update' || value === 'delete' || value === 'list';
}

export function parseManageMemoryArgs(value: unknown): ManageMemoryArgs | null {
  const raw = asRecord(value);
  if (!raw || !isAction(raw.action)) return null;
  return {
    action: raw.action,
    id: nonEmpty(raw.id),
    content: typeof raw.content === 'string' && raw.content.trim() ? raw.content.trim() : undefined,
    pinned: typeof raw.pinned === 'boolean' ? raw.pinned : undefined,
    expiresInDays: nonNegInt(raw.expiresInDays),
    expiresDate: nonEmpty(raw.expiresDate),
    clearExpiry: raw.clearExpiry === true,
    pinnedOnly: raw.pinnedOnly === true,
    query: nonEmpty(raw.query),
    limit: nonNegInt(raw.limit),
  };
}

function parseCounts(raw: unknown): ManageMemoryCounts | null {
  const obj = asRecord(raw);
  if (!obj) return null;
  const pinned = nonNegInt(obj.pinned);
  const maxPinned = nonNegInt(obj.maxPinned);
  const hot = nonNegInt(obj.hot);
  const total = nonNegInt(obj.total);
  if (pinned === undefined || maxPinned === undefined || hot === undefined || total === undefined) {
    return null;
  }
  return { pinned, maxPinned, hot, total };
}

function parseEntry(raw: unknown): ManageMemoryEntry | null {
  const obj = asRecord(raw);
  if (!obj || typeof obj.id !== 'string' || typeof obj.content !== 'string') return null;
  return {
    id: shortMemoryId(obj.id),
    content: obj.content,
    pinned: obj.pinned === true,
    source: obj.source === 'user' ? 'user' : 'baka',
    createdAt: typeof obj.createdAt === 'number' ? obj.createdAt : 0,
    expiresAt: typeof obj.expiresAt === 'number' ? obj.expiresAt : undefined,
  };
}

export function parseManageMemoryResult(value: unknown): ManageMemoryResult | null {
  const outer = asRecord(value);
  if (!outer) return null;
  const obj = outer.kind === 'completed' && 'value' in outer ? asRecord(outer.value) : outer;
  if (!obj || typeof obj.ok !== 'boolean') return null;
  const counts = parseCounts(obj.counts);
  if (!counts) return null;
  const entries = Array.isArray(obj.entries)
    ? obj.entries.map(parseEntry).filter((item): item is ManageMemoryEntry => item !== null)
    : undefined;
  return {
    ok: obj.ok,
    id: nonEmpty(obj.id) ? shortMemoryId(String(obj.id)) : undefined,
    pinned: typeof obj.pinned === 'boolean' ? obj.pinned : undefined,
    expiresAt: typeof obj.expiresAt === 'number' ? obj.expiresAt : undefined,
    counts,
    entries,
  };
}

export function extractManageMemoryError(value: unknown): string | null {
  if (typeof value === 'string' && value.trim()) return value.trim();
  const obj = asRecord(value);
  if (!obj) return null;
  if (obj.kind === 'failed' && typeof obj.message === 'string' && obj.message.trim()) {
    return obj.message.trim();
  }
  if (typeof obj.message === 'string' && obj.message.trim()) return obj.message.trim();
  if (typeof obj.error === 'string' && obj.error.trim()) return obj.error.trim();
  return null;
}

export function formatMemoryExpiry(
  expiresAt: number | undefined,
  args: Pick<ManageMemoryArgs, 'expiresDate' | 'expiresInDays' | 'clearExpiry'> | null,
  labels: Pick<
    ManageMemoryLabels,
    'expiresDate' | 'expiredDate' | 'expiresInDays' | 'expirationCleared'
  >,
  nowMs = Date.now(),
): { text: string; expired: boolean } | null {
  if (expiresAt !== undefined) {
    const formatted = formatExpiryDate(expiresAt);
    if (!formatted) return null;
    return expiresAt <= nowMs
      ? { text: labels.expiredDate(formatted), expired: true }
      : { text: labels.expiresDate(formatted), expired: false };
  }
  if (args?.clearExpiry) {
    return { text: labels.expirationCleared, expired: false };
  }
  if (args?.expiresDate) {
    return { text: labels.expiresDate(args.expiresDate), expired: false };
  }
  if (args?.expiresInDays !== undefined && args.expiresInDays > 0) {
    return { text: labels.expiresInDays(args.expiresInDays), expired: false };
  }
  return null;
}

export function formatMemoryCounts(
  counts: ManageMemoryCounts,
  labels: Pick<ManageMemoryLabels, 'memoriesCount' | 'activeCount' | 'pinnedRatio'>,
): string {
  const parts = [labels.memoriesCount(counts.total)];
  if (counts.total > 0) {
    parts.push(labels.activeCount(counts.hot));
    parts.push(labels.pinnedRatio(counts.pinned, counts.maxPinned || 20));
  }
  return parts.join(' · ');
}

export function buildManageMemorySummary(
  args: ManageMemoryArgs | null,
  result: ManageMemoryResult | null,
  labels: ManageMemoryLabels,
  nowMs = Date.now(),
): ManageMemorySummary | null {
  if (!args) return null;
  const actionLabel =
    args.action === 'add'
      ? labels.add
      : args.action === 'update'
        ? labels.update
        : args.action === 'delete'
          ? labels.delete
          : labels.list;
  const id = result?.id ?? (args.id ? shortMemoryId(args.id) : undefined);
  const pinnedBadge =
    result !== null &&
    (args.action === 'add' || args.action === 'update') &&
    result.pinned === true;

  let detail = '';
  switch (args.action) {
    case 'add': {
      const preview = args.content ? previewMemoryLine(args.content) : '';
      detail = [id, preview].filter(Boolean).join(' · ');
      break;
    }
    case 'update': {
      const preview = args.content ? previewMemoryLine(args.content) : '';
      const fallbackNote =
        !preview && result !== null
          ? result.pinned === false
            ? labels.unpinned
            : (formatMemoryExpiry(result.expiresAt, args, labels, nowMs)?.text ?? '')
          : '';
      detail = [id, preview || fallbackNote].filter(Boolean).join(' · ');
      break;
    }
    case 'delete': {
      detail = id ?? '';
      break;
    }
    case 'list': {
      const parts: string[] = [];
      if (args.query) parts.push(args.query);
      if (args.pinnedOnly) parts.push(labels.pinnedOnly);
      if (result) {
        const shown = result.entries?.length;
        if (shown !== undefined && shown !== result.counts.total) {
          parts.push(labels.showingOf(shown, result.counts.total));
        } else {
          parts.push(labels.memoriesCount(result.counts.total));
        }
        if (result.counts.pinned > 0) {
          parts.push(labels.pinnedCount(result.counts.pinned));
        }
      }
      detail = parts.join(' · ');
      break;
    }
  }

  const fullText = [actionLabel, pinnedBadge ? labels.pinned : '', detail]
    .filter(Boolean)
    .join(' · ');
  return { actionLabel, pinnedBadge, detail, fullText };
}
