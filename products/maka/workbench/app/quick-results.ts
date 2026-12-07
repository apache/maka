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

export const MAX_USAGE = 200;
const MAX_ROWS = 30;
const MAX_RECOMMENDED = 4;
const FREQUENT_USES = 5;

export type Used = { uses: number; lastUsed: number };
export type Usage = Readonly<Record<string, Used>>;

const weight = (used: Used | undefined) =>
  used === undefined ? 0 : Math.min(used.uses, 50) + Math.min(used.lastUsed / 1e13, 1);

export type LegacyLibraryToolId = 'links' | 'snippets' | 'notes';

export const LEGACY_LIBRARY_ITEMS_KEY = 'maka.quick-library.items';
const LEGACY_LIBRARY_USAGE_PREFIX = 'quick-library-ui/tool/';

const LEGACY_USAGE_KEYS: readonly (readonly [legacy: string, current: string])[] = [
  ['conversations-ui/quickConversations/history', 'quick-qa-ui/tool/history'],
  ['conversations-ui/quickConversations/bot', 'quick-chat-ui/tool/bot'],
  ['conversations-ui/quickConversations/sessions', 'quick-chat-ui/tool/sessions'],
  ['quick-library-ui/tool/links', 'quick-library-ui/links/links'],
  ['quick-library-ui/tool/snippets', 'quick-library-ui/snippets/snippets'],
  ['quick-library-ui/tool/notes', 'quick-library-ui/notes/notes'],
];

const STATIC_LEGACY_LIBRARY_IDS = new Set(['links', 'snippets', 'notes']);

const LIBRARY_KIND_TO_TOOL_ID: Readonly<Record<string, LegacyLibraryToolId>> = {
  link: 'links',
  snippet: 'snippets',
  note: 'notes',
};

export function parseUsage(stored: string | null): Usage {
  if (stored === null) return {};
  const parsed: unknown = JSON.parse(stored);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed))
    throw new Error('Quick launcher usage is not an object');
  return parsed as Usage;
}

export function hasLegacyLibraryItemUsage(usage: Usage): boolean {
  return Object.keys(usage).some(
    (key) =>
      key.startsWith(LEGACY_LIBRARY_USAGE_PREFIX) &&
      !STATIC_LEGACY_LIBRARY_IDS.has(key.slice(LEGACY_LIBRARY_USAGE_PREFIX.length)),
  );
}

export function parseLibraryToolKinds(
  stored: string | null,
): ReadonlyMap<string, LegacyLibraryToolId> {
  const map = new Map<string, LegacyLibraryToolId>();
  if (stored === null) return map;
  const parsed: unknown = JSON.parse(stored);
  if (!Array.isArray(parsed)) throw new Error('Quick library items are damaged.');
  for (const item of parsed) {
    if (typeof item !== 'object' || item === null) continue;
    const { id, kind } = item as { id?: unknown; kind?: unknown };
    if (typeof id !== 'string' || typeof kind !== 'string') continue;
    const toolId = LIBRARY_KIND_TO_TOOL_ID[kind];
    if (toolId) map.set(id, toolId);
  }
  return map;
}

function mergeUsed(existing: Used | undefined, legacy: Used): Used {
  if (existing === undefined) return legacy;
  return {
    uses: existing.uses + legacy.uses,
    lastUsed: Math.max(existing.lastUsed, legacy.lastUsed),
  };
}

export function migrateUsage(
  usage: Usage,
  libraryKinds?: ReadonlyMap<string, LegacyLibraryToolId> | null,
): { value: Usage; migrated: boolean } {
  let migrated = false;
  let next: Record<string, Used> | null = null;
  for (const [legacyKey, currentKey] of LEGACY_USAGE_KEYS) {
    if (!Object.hasOwn(usage, legacyKey)) continue;
    if (next === null) next = { ...usage };
    const legacy = next[legacyKey];
    delete next[legacyKey];
    if (legacy !== undefined && !Object.hasOwn(next, currentKey)) {
      next[currentKey] = legacy;
    }
    migrated = true;
  }
  if (libraryKinds !== undefined && libraryKinds !== null) {
    const source = next ?? usage;
    for (const key of Object.keys(source)) {
      if (!key.startsWith(LEGACY_LIBRARY_USAGE_PREFIX)) continue;
      if (next === null) next = { ...usage };
      const legacy = next[key];
      delete next[key];
      const itemId = key.slice(LEGACY_LIBRARY_USAGE_PREFIX.length);
      const toolId = libraryKinds.get(itemId);
      if (legacy !== undefined && toolId) {
        const currentKey = `quick-library-ui/${toolId}/${itemId}`;
        next[currentKey] = mergeUsed(next[currentKey], legacy);
      }
      migrated = true;
    }
  }
  return { value: next ?? usage, migrated };
}

export function recordUse(usage: Usage, key: string, at: number): Usage {
  const next = { ...usage, [key]: { uses: (usage[key]?.uses ?? 0) + 1, lastUsed: at } };
  const keys = Object.keys(next);
  if (keys.length > MAX_USAGE) {
    const oldest = keys.reduce((left, right) =>
      next[left]!.lastUsed <= next[right]!.lastUsed ? left : right,
    );
    delete next[oldest];
  }
  return next;
}

/** Best match first; among equal matches, what has been used most. */
export function ranked<T extends { key: string; match: number }>(
  candidates: readonly T[],
  usage: Usage,
  limit = MAX_ROWS,
): T[] {
  return [...candidates]
    .sort(
      (left, right) =>
        left.match - right.match || weight(usage[right.key]) - weight(usage[left.key]),
    )
    .slice(0, limit);
}

export function recommended<
  T extends { key: string; remembered: boolean; recommendedAt?: number | undefined },
>(candidates: readonly T[], usage: Usage): T[] {
  return candidates
    .filter(
      (candidate) =>
        candidate.recommendedAt !== undefined ||
        (candidate.remembered && usage[candidate.key] !== undefined),
    )
    .sort((left, right) => {
      if (left.recommendedAt !== undefined || right.recommendedAt !== undefined)
        return (right.recommendedAt ?? -Infinity) - (left.recommendedAt ?? -Infinity);
      return weight(usage[right.key]) - weight(usage[left.key]);
    })
    .slice(0, MAX_RECOMMENDED);
}

export const isFrequent = (used: Used) => used.uses >= FREQUENT_USES;

export const STARTER_COMMANDS: readonly string[] = [
  'maka.quick-chat/bot',
  'maka.applications/search',
  'maka.clipboard-history/history',
  'maka.screenshot/capture',
  'maka.quick-chat/sessions',
  'maka.file-search/search',
  'maka.symbols/symbols',
];

/**
 * Curated starter commands for a fresh profile once usage has loaded, keeping
 * the Tools list intact and avoiding a cold-start flash before history loads.
 */
export function homeRecommendations<Row, Tool extends Row>(
  personalized: readonly Row[],
  tools: readonly Tool[],
  commandId: (tool: Tool) => string,
  usageLoaded: boolean,
  preferred: readonly string[] = STARTER_COMMANDS,
): readonly Row[] {
  if (personalized.length > 0) return personalized;
  if (!usageLoaded || tools.length <= MAX_RECOMMENDED) return [];
  const byId = new Map(tools.map((tool) => [commandId(tool), tool]));
  const starters: Row[] = [];
  for (const id of preferred) {
    const match = byId.get(id);
    if (match !== undefined) {
      starters.push(match);
      if (starters.length === MAX_RECOMMENDED) break;
    }
  }
  return starters;
}

export type RowSelection = { key: string; index: number } | null;

export function selectedRowIndex(rows: readonly { key: string }[], selection: RowSelection) {
  if (!rows.length) return -1;
  if (!selection) return 0;
  if (rows[selection.index]?.key === selection.key) return selection.index;
  const current = rows.findIndex((row) => row.key === selection.key);
  return current >= 0 ? current : Math.min(selection.index, rows.length - 1);
}
