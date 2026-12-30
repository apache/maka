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
export const MAX_APPS_PER_ENTRY = 8;
const MAX_ROWS = 30;
export const MAX_RECOMMENDED = 4;
const FREQUENT_USES = 5;

export const TIME_BUCKETS = ['morning', 'afternoon', 'evening', 'night'] as const;
export type TimeBucket = (typeof TIME_BUCKETS)[number];

export type Used = {
  uses: number;
  lastUsed: number;
  apps?: Readonly<Record<string, number>> | undefined;
  buckets?: Readonly<Partial<Record<TimeBucket, number>>> | undefined;
};
export type Usage = Readonly<Record<string, Used>>;

export type UsageContext = {
  app?: string | null | undefined;
  bucket?: TimeBucket | null | undefined;
  now?: number | undefined;
};

export function timeBucketFor(at: number): TimeBucket {
  const hour = new Date(at).getHours();
  if (hour >= 5 && hour < 12) return 'morning';
  if (hour >= 12 && hour < 18) return 'afternoon';
  if (hour >= 18 && hour < 23) return 'evening';
  return 'night';
}

export function normalizeAppId(app: string | null | undefined): string | null {
  if (typeof app !== 'string') return null;
  const trimmed = app.trim().toLowerCase();
  return trimmed.length > 0 ? trimmed.slice(0, 128) : null;
}

function positiveCount(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : 0;
}

function pruneAppEntries(
  source: Iterable<readonly [string, number]>,
  limit = MAX_APPS_PER_ENTRY,
  pinnedApp?: string | null,
): Record<string, number> | undefined {
  const entries: [string, number][] = [];
  for (const [key, count] of source) {
    const valid = positiveCount(count);
    if (valid > 0) entries.push([key, valid]);
  }
  if (entries.length === 0) return undefined;
  entries.sort(([leftKey, leftCount], [rightKey, rightCount]) => {
    if (rightCount !== leftCount) return rightCount - leftCount;
    if (pinnedApp) {
      if (leftKey === pinnedApp) return -1;
      if (rightKey === pinnedApp) return 1;
    }
    return leftKey < rightKey ? -1 : leftKey > rightKey ? 1 : 0;
  });
  const kept = entries.slice(0, limit);
  if (pinnedApp && entries.length > limit && limit > 0) {
    const pinnedIndex = entries.findIndex(([key]) => key === pinnedApp);
    const pinned = pinnedIndex >= limit ? entries[pinnedIndex] : undefined;
    if (pinned) kept[limit - 1] = pinned;
  }
  return Object.fromEntries(kept);
}

function pruneApps(
  apps: Readonly<Record<string, number>>,
  limit = MAX_APPS_PER_ENTRY,
  pinnedApp?: string | null,
): Record<string, number> | undefined {
  return pruneAppEntries(Object.entries(apps), limit, pinnedApp);
}

function mergeApps(
  left: Readonly<Record<string, number>> | undefined,
  right: Readonly<Record<string, number>> | undefined,
): Record<string, number> | undefined {
  if (!left && !right) return undefined;
  const combined = new Map<string, number>();
  for (const source of [left, right]) {
    if (!source) continue;
    for (const [rawKey, rawCount] of Object.entries(source)) {
      const key = normalizeAppId(rawKey);
      const count = positiveCount(rawCount);
      if (key && count > 0) combined.set(key, (combined.get(key) ?? 0) + count);
    }
  }
  return pruneAppEntries(combined);
}

function mergeBuckets(
  left: Readonly<Partial<Record<TimeBucket, number>>> | undefined,
  right: Readonly<Partial<Record<TimeBucket, number>>> | undefined,
): Partial<Record<TimeBucket, number>> | undefined {
  if (!left && !right) return undefined;
  const combined: Partial<Record<TimeBucket, number>> = {};
  let hasAny = false;
  for (const bucket of TIME_BUCKETS) {
    const count = positiveCount(left?.[bucket]) + positiveCount(right?.[bucket]);
    if (count > 0) {
      combined[bucket] = count;
      hasAny = true;
    }
  }
  return hasAny ? combined : undefined;
}

export function contextualWeight(used: Used | undefined, context?: UsageContext): number {
  if (used === undefined) return 0;
  const uses = positiveCount(used.uses);
  const lastUsed =
    typeof used.lastUsed === 'number' && Number.isFinite(used.lastUsed) ? used.lastUsed : 0;
  const baseFreq = Math.min(uses, 50);
  const recency =
    context?.now !== undefined
      ? 3 / (1 + Math.max(0, (context.now - lastUsed) / 3_600_000) / 48) +
        Math.min(Math.max(lastUsed, 0) / 1e13, 1) * 0.1
      : Math.min(Math.max(lastUsed, 0) / 1e13, 1);

  const app = normalizeAppId(context?.app);
  const appUses =
    app && used.apps && Object.hasOwn(used.apps, app) ? positiveCount(used.apps[app]) : 0;
  const appBoost =
    appUses > 0 ? Math.min(appUses, 20) * 1.2 + (appUses / Math.max(uses, 1)) * 6 : 0;

  const bucket =
    context?.bucket ?? (context?.now !== undefined ? timeBucketFor(context.now) : null);
  const bucketUses = bucket ? positiveCount(used.buckets?.[bucket]) : 0;
  const bucketBoost =
    bucketUses > 0 ? Math.min(bucketUses, 15) * 0.5 + (bucketUses / Math.max(uses, 1)) * 3 : 0;

  return baseFreq + recency + appBoost + bucketBoost;
}

export type LegacyLibraryToolId = 'links' | 'snippets' | 'notes';

export const LEGACY_LIBRARY_ITEMS_KEY = 'maka.quick-library.items';
const LEGACY_LIBRARY_USAGE_PREFIX = 'quick-library-ui/tool/';
const LEGACY_LIBRARY_NOTES_USAGE_PREFIX = 'quick-library-ui/notes/';

const LEGACY_USAGE_KEYS: readonly (readonly [legacy: string, current: string])[] = [
  ['conversations-ui/quickConversations/history', 'quick-qa-ui/tool/history'],
  ['quick-chat-ui/tool/bot', 'quick-chat-ui/tool/baka'],
  ['conversations-ui/quickConversations/bot', 'quick-chat-ui/tool/baka'],
  ['maka.quick-chat/bot', 'maka.quick-chat/baka'],
  ['conversations-ui/quickConversations/sessions', 'quick-chat-ui/tool/sessions'],
  ['quick-library-ui/tool/links', 'quick-library-ui/links/links'],
  ['quick-library-ui/tool/snippets', 'quick-library-ui/snippets/snippets'],
  ['quick-library-ui/tool/notes', 'quick-notes-ui/tool/notes'],
  ['quick-library-ui/notes/notes', 'quick-notes-ui/tool/notes'],
];

const STATIC_LEGACY_LIBRARY_IDS = new Set(['links', 'snippets', 'notes']);

const LIBRARY_KIND_TO_TOOL_ID: Readonly<Record<string, LegacyLibraryToolId>> = {
  link: 'links',
  snippet: 'snippets',
  note: 'notes',
};

function sanitizeUsedEntry(raw: unknown): Used | null {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return null;
  const record = raw as {
    uses?: unknown;
    lastUsed?: unknown;
    apps?: unknown;
    buckets?: unknown;
  };
  if (
    typeof record.uses !== 'number' ||
    !Number.isFinite(record.uses) ||
    !Number.isInteger(record.uses) ||
    record.uses < 0
  ) {
    return null;
  }
  if (typeof record.lastUsed !== 'number' || !Number.isFinite(record.lastUsed)) {
    return null;
  }
  let apps: Record<string, number> | undefined;
  if (typeof record.apps === 'object' && record.apps !== null && !Array.isArray(record.apps)) {
    apps = pruneApps(record.apps as Readonly<Record<string, number>>);
  }
  let buckets: Partial<Record<TimeBucket, number>> | undefined;
  if (
    typeof record.buckets === 'object' &&
    record.buckets !== null &&
    !Array.isArray(record.buckets)
  ) {
    const rawBuckets = record.buckets as Record<string, unknown>;
    const clean: Partial<Record<TimeBucket, number>> = {};
    let hasBucket = false;
    for (const bucket of TIME_BUCKETS) {
      const count = positiveCount(rawBuckets[bucket]);
      if (count > 0) {
        clean[bucket] = count;
        hasBucket = true;
      }
    }
    if (hasBucket) buckets = clean;
  }
  return {
    uses: record.uses,
    lastUsed: record.lastUsed,
    ...(apps ? { apps } : {}),
    ...(buckets ? { buckets } : {}),
  };
}

export function parseUsage(stored: string | null): Usage {
  if (stored === null) return {};
  const parsed: unknown = JSON.parse(stored);
  if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed))
    throw new Error('Quick launcher usage is not an object');
  const clean: Record<string, Used> = {};
  for (const [key, entry] of Object.entries(parsed as Record<string, unknown>)) {
    const valid = sanitizeUsedEntry(entry);
    if (valid !== null) clean[key] = valid;
  }
  return clean;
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

function mergeUsed(existing: Used | undefined, legacy: unknown): Used | undefined {
  const validExisting = existing === undefined ? null : sanitizeUsedEntry(existing);
  const validLegacy = sanitizeUsedEntry(legacy);
  if (validLegacy === null) return validExisting ?? undefined;
  if (validExisting === null) return validLegacy;
  const apps = mergeApps(validExisting.apps, validLegacy.apps);
  const buckets = mergeBuckets(validExisting.buckets, validLegacy.buckets);
  return {
    uses: validExisting.uses + validLegacy.uses,
    lastUsed: Math.max(validExisting.lastUsed, validLegacy.lastUsed),
    ...(apps ? { apps } : {}),
    ...(buckets ? { buckets } : {}),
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
    const merged = mergeUsed(next[currentKey], legacy);
    if (merged !== undefined) {
      next[currentKey] = merged;
    } else {
      delete next[currentKey];
    }
    migrated = true;
  }
  const noteSource = next ?? usage;
  for (const key of Object.keys(noteSource)) {
    if (!key.startsWith(LEGACY_LIBRARY_NOTES_USAGE_PREFIX)) continue;
    const itemId = key.slice(LEGACY_LIBRARY_NOTES_USAGE_PREFIX.length);
    if (!itemId || itemId === 'notes') continue;
    if (next === null) next = { ...usage };
    const legacy = next[key];
    delete next[key];
    const currentKey = `quick-notes-ui/tool/${itemId}`;
    const merged = mergeUsed(next[currentKey], legacy);
    if (merged !== undefined) {
      next[currentKey] = merged;
    } else {
      delete next[currentKey];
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
      if (toolId) {
        const currentKey =
          toolId === 'notes'
            ? `quick-notes-ui/tool/${itemId}`
            : `quick-library-ui/${toolId}/${itemId}`;
        const merged = mergeUsed(next[currentKey], legacy);
        if (merged !== undefined) {
          next[currentKey] = merged;
        } else {
          delete next[currentKey];
        }
      }
      migrated = true;
    }
  }
  return { value: next ?? usage, migrated };
}

function usedEntry(usage: Usage, key: string): Used | undefined {
  return Object.hasOwn(usage, key) ? usage[key] : undefined;
}

export function recordUse(
  usage: Usage,
  key: string,
  at: number,
  context?: Pick<UsageContext, 'app' | 'bucket'>,
): Usage {
  const previous = usedEntry(usage, key);
  const bucket = context?.bucket ?? timeBucketFor(at);
  const nextBuckets: Partial<Record<TimeBucket, number>> = { ...(previous?.buckets ?? {}) };
  nextBuckets[bucket] = positiveCount(nextBuckets[bucket]) + 1;

  const app = normalizeAppId(context?.app);
  let nextApps: Record<string, number> | undefined;
  if (app !== null) {
    const rawApps = new Map<string, number>();
    if (previous?.apps) {
      for (const [existingKey, count] of Object.entries(previous.apps)) {
        const normalized = normalizeAppId(existingKey);
        const validCount = positiveCount(count);
        if (normalized && validCount > 0) {
          rawApps.set(normalized, (rawApps.get(normalized) ?? 0) + validCount);
        }
      }
    }
    rawApps.set(app, (rawApps.get(app) ?? 0) + 1);
    nextApps = pruneAppEntries(rawApps, MAX_APPS_PER_ENTRY, app);
  } else if (previous?.apps) {
    nextApps = pruneApps(previous.apps);
  }

  const entry: Used = {
    uses: positiveCount(previous?.uses) + 1,
    lastUsed: at,
    ...(nextApps ? { apps: nextApps } : {}),
    buckets: nextBuckets,
  };

  const next: Record<string, Used> = { ...usage, [key]: entry };
  const keys = Object.keys(next);
  if (keys.length > MAX_USAGE) {
    const oldest = keys.reduce((left, right) =>
      next[left]!.lastUsed <= next[right]!.lastUsed ? left : right,
    );
    delete next[oldest];
  }
  return next;
}

export function ranked<T extends { key: string; match: number }>(
  candidates: readonly T[],
  usage: Usage,
  limit = MAX_ROWS,
  context?: UsageContext,
): T[] {
  return [...candidates]
    .sort(
      (left, right) =>
        left.match - right.match ||
        contextualWeight(usedEntry(usage, right.key), context) -
          contextualWeight(usedEntry(usage, left.key), context),
    )
    .slice(0, limit);
}

export function recommended<
  T extends { key: string; remembered: boolean; recommendedAt?: number | undefined },
>(candidates: readonly T[], usage: Usage, context?: UsageContext, limit = MAX_RECOMMENDED): T[] {
  const unique = new Map<string, T>();
  for (const candidate of candidates) {
    const existing = unique.get(candidate.key);
    if (existing === undefined) {
      unique.set(candidate.key, candidate);
    } else if (
      candidate.recommendedAt !== undefined &&
      (existing.recommendedAt === undefined || candidate.recommendedAt > existing.recommendedAt)
    ) {
      unique.set(candidate.key, candidate);
    }
  }
  return [...unique.values()]
    .filter(
      (candidate) =>
        candidate.recommendedAt !== undefined ||
        (candidate.remembered && usedEntry(usage, candidate.key) !== undefined),
    )
    .sort((left, right) => {
      if (left.recommendedAt !== undefined || right.recommendedAt !== undefined)
        return (right.recommendedAt ?? -Infinity) - (left.recommendedAt ?? -Infinity);
      return (
        contextualWeight(usedEntry(usage, right.key), context) -
        contextualWeight(usedEntry(usage, left.key), context)
      );
    })
    .slice(0, limit);
}

export const isFrequent = (used: Used) => used.uses >= FREQUENT_USES;

export function entryRecommendedAt(entry: {
  readonly unread?: boolean | undefined;
  readonly recommendedAt?: number | undefined;
}): number | undefined {
  if (typeof entry.recommendedAt === 'number' && Number.isFinite(entry.recommendedAt)) {
    return entry.recommendedAt;
  }
  return entry.unread === true ? 0 : undefined;
}

export interface EntryTrailing {
  readonly shortcut?: string | undefined;
  readonly label: string;
}

export function entryTrailing(options: {
  readonly unread?: boolean | undefined;
  readonly trailing?: string | undefined;
  readonly shortcutLabel?: string | undefined;
  readonly commandLabel: string;
}): EntryTrailing {
  if (options.unread && options.trailing) {
    return { label: options.trailing };
  }
  return options.shortcutLabel
    ? { shortcut: options.shortcutLabel, label: options.commandLabel }
    : { label: options.trailing ?? options.commandLabel };
}

export function resolveRowPluginName(
  title: string,
  pluginName: string | undefined,
): string | undefined {
  const trimmed = pluginName?.trim();
  if (!trimmed) return undefined;
  if (trimmed.toLowerCase() === title.trim().toLowerCase()) return undefined;
  return trimmed;
}

export function resolveEntryAliasTag(alias: string | undefined): string | undefined {
  const trimmed = alias?.trim();
  return trimmed ? trimmed : undefined;
}

export function deduplicateHomeTools<Row extends { readonly key: string }>(
  recommendedRows: readonly Row[],
  toolRows: readonly Row[],
): readonly Row[] {
  if (recommendedRows.length === 0) return toolRows;
  const seen = new Set(recommendedRows.map((row) => row.key));
  return toolRows.filter((row) => !seen.has(row.key));
}

export const STARTER_COMMANDS: readonly string[] = [
  'maka.quick-chat/baka',
  'maka.applications/search',
  'maka.clipboard-history/history',
  'maka.screenshot/capture',
  'maka.quick-chat/sessions',
  'maka.file-search/search',
  'maka.symbols/symbols',
];

export function homeRecommendations<Row extends { key: string }, Tool extends Row>(
  personalized: readonly Row[],
  tools: readonly Tool[],
  commandId: (tool: Tool) => string,
  usageLoaded: boolean,
  preferred: readonly string[] = STARTER_COMMANDS,
  limit = MAX_RECOMMENDED,
): readonly Row[] {
  if (limit <= 0) return [];
  const rows: Row[] = personalized.slice(0, limit);
  if (rows.length >= limit || !usageLoaded || tools.length <= limit) return rows;
  const seen = new Set(rows.map((row) => row.key));
  const byId = new Map(tools.map((tool) => [commandId(tool), tool]));
  for (const id of preferred) {
    const match = byId.get(id);
    if (match === undefined || seen.has(match.key)) continue;
    seen.add(match.key);
    rows.push(match);
    if (rows.length === limit) break;
  }
  return rows;
}

export interface FrontmostHost {
  frontmostApplication(): Promise<string | null | undefined>;
}

export interface FrontmostTrackerOptions {
  host: FrontmostHost;
  setApp(app: string | null): void;
  setOpenAt?(at: number): void;
  isActive(): boolean;
  now?: () => number;
}

export function createFrontmostTracker(options: FrontmostTrackerOptions) {
  const now = options.now ?? Date.now;
  let ticket = 0;
  let activeTicket: number | null = null;
  let currentApp: string | null = null;
  let hasResult = false;
  let inFlight: Promise<string | null> | null = null;

  const capture = async (): Promise<string | null> => {
    try {
      return normalizeAppId(await options.host.frontmostApplication());
    } catch {
      return null;
    }
  };

  const clear = () => {
    ticket += 1;
    activeTicket = null;
    currentApp = null;
    hasResult = false;
    inFlight = null;
    options.setApp(null);
  };

  const refresh = (): Promise<string | null> => {
    const current = ++ticket;
    activeTicket = current;
    currentApp = null;
    hasResult = false;
    options.setOpenAt?.(now());
    options.setApp(null);
    const pending = capture();
    inFlight = pending;
    void pending.then((app) => {
      if (inFlight === pending) inFlight = null;
      if (current === ticket && options.isActive()) {
        currentApp = app;
        hasResult = true;
        options.setApp(app);
      }
    });
    return pending;
  };

  const sync = (opened: boolean, enabled: boolean) => {
    if (!enabled || !opened) {
      clear();
      return;
    }
    if (activeTicket === ticket) return;
    void refresh();
  };

  const currentOrCapture = (): Promise<string | null> => {
    if (activeTicket === ticket) {
      if (inFlight !== null) return inFlight;
      if (hasResult) return Promise.resolve(currentApp);
    }
    return capture();
  };

  return {
    capture,
    refresh,
    sync,
    clear,
    currentOrCapture,
  };
}

export type RowSelection = { key: string; index: number } | null;

export function selectedRowIndex(rows: readonly { key: string }[], selection: RowSelection) {
  if (!rows.length) return -1;
  if (!selection) return 0;
  if (rows[selection.index]?.key === selection.key) return selection.index;
  const current = rows.findIndex((row) => row.key === selection.key);
  return current >= 0 ? current : Math.min(selection.index, rows.length - 1);
}

/**
 * Reconciles row selection immediately after an item action executes (for example deleting or
 * reordering an item via Pin/Unpin). Returns `undefined` when the previously selected item stayed
 * at the same index so existing selection state remains untouched.
 */
export function selectionAfterAction(
  rows: readonly { key: string }[],
  previousKey: string | undefined,
  previousIndex: number,
): RowSelection | undefined {
  if (!rows.length) return null;
  if (previousKey === undefined) return undefined;
  const currentIndex = rows.findIndex((row) => row.key === previousKey);
  if (currentIndex >= 0) {
    return currentIndex === previousIndex ? undefined : { key: previousKey, index: currentIndex };
  }
  const nextIndex = Math.min(Math.max(previousIndex, 0), rows.length - 1);
  return { key: rows[nextIndex]!.key, index: nextIndex };
}

export interface UsageStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface UsagePersistenceOptions {
  storage: UsageStorage;
  usageKey: string;
  prepare?: (() => Promise<void>) | undefined;
  onChange(next: Usage): void;
  onLoaded(): void;
  onError(reason: unknown): void;
  onSaved?(): void;
  now?: () => number;
}

export function createUsagePersistence(options: UsagePersistenceOptions) {
  const now = options.now ?? Date.now;
  let current: Usage = {};
  let saving: Promise<void> = Promise.resolve();
  let initialized = false;
  let loadFailed = false;
  const pendingRecords: Array<{ key: string; at: number; context?: UsageContext | undefined }> = [];

  const initPromise = Promise.resolve(options.prepare ? options.prepare() : undefined)
    .catch(() => undefined)
    .then(() => options.storage.getItem(options.usageKey))
    .then(async (stored) => {
      const parsed = parseUsage(stored);
      let libraryKinds: ReturnType<typeof parseLibraryToolKinds> | null = null;
      if (hasLegacyLibraryItemUsage(parsed)) {
        try {
          libraryKinds = parseLibraryToolKinds(
            await options.storage.getItem(LEGACY_LIBRARY_ITEMS_KEY),
          );
        } catch {
          libraryKinds = null;
        }
      }
      const { value, migrated } = migrateUsage(parsed, libraryKinds);
      let merged = value;
      for (const entry of pendingRecords) {
        merged = recordUse(merged, entry.key, entry.at, entry.context);
      }
      const hadPending = pendingRecords.length > 0;
      pendingRecords.length = 0;
      initialized = true;
      current = merged;
      options.onChange(merged);
      options.onLoaded();
      if (migrated || hadPending) {
        const serialized = JSON.stringify(merged);
        saving = saving
          .then(() => options.storage.setItem(options.usageKey, serialized))
          .then(() => options.onSaved?.(), options.onError);
      }
    })
    .catch((reason) => {
      loadFailed = true;
      initialized = true;
      pendingRecords.length = 0;
      options.onError(reason);
    });
  saving = initPromise;

  return {
    ready: () => saving,
    record(key: string, context?: UsageContext) {
      const at = now();
      const next = recordUse(current, key, at, context);
      current = next;
      options.onChange(next);
      if (loadFailed) return;
      if (!initialized) {
        pendingRecords.push({ key, at, context });
        return;
      }
      const serialized = JSON.stringify(next);
      saving = saving
        .then(() => options.storage.setItem(options.usageKey, serialized))
        .then(() => options.onSaved?.(), options.onError);
    },
  };
}
