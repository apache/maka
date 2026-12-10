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

import type { QuickFallback } from '../../../../packages/plugin-sdk/src/workbench-views.js';

export const FALLBACK_PREFS_STORAGE_KEY = 'maka.quick-launcher.fallbacks';
export const FALLBACK_PREFS_VERSION = 1 as const;
export const FALLBACK_DISCOVERY_QUERY = '…';

export interface FallbackSource<Tool = unknown> {
  readonly toolPath: string;
  readonly packageId?: string | undefined;
  readonly toolId?: string | undefined;
  readonly tool: Tool;
  readonly fallbacks?: ((query: string) => readonly QuickFallback[]) | undefined;
}

export interface FallbackPrefs {
  readonly version: typeof FALLBACK_PREFS_VERSION;
  readonly order: readonly string[];
  readonly disabled: readonly string[];
}

export type FallbackMoveDirection = 'up' | 'down';

export const DEFAULT_FALLBACK_PREFS: FallbackPrefs = Object.freeze({
  version: FALLBACK_PREFS_VERSION,
  order: Object.freeze([]),
  disabled: Object.freeze([]),
});

const DEFAULT_FALLBACK_PACKAGE_PRIORITY: Readonly<Record<string, number>> = {
  'maka.quick-chat': 0,
  'maka.quick-qa': 1,
  'maka.quick-library': 2,
};

const DEFAULT_FALLBACK_OTHER_PRIORITY = Object.keys(DEFAULT_FALLBACK_PACKAGE_PRIORITY).length;

function compareCodeUnits(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function fallbackSourcePriority(source: FallbackSource<unknown>): number {
  const pkg = source.packageId;
  if (pkg !== undefined && Object.hasOwn(DEFAULT_FALLBACK_PACKAGE_PRIORITY, pkg)) {
    return DEFAULT_FALLBACK_PACKAGE_PRIORITY[pkg]!;
  }
  return DEFAULT_FALLBACK_OTHER_PRIORITY;
}

export function sortFallbackSources<Tool>(
  sources: readonly FallbackSource<Tool>[],
): FallbackSource<Tool>[] {
  return sources
    .map((source, index) => ({ source, index }))
    .sort((left, right) => {
      const rankDiff = fallbackSourcePriority(left.source) - fallbackSourcePriority(right.source);
      if (rankDiff !== 0) return rankDiff;
      const pkgDiff = compareCodeUnits(left.source.packageId ?? '', right.source.packageId ?? '');
      if (pkgDiff !== 0) return pkgDiff;
      const toolDiff = compareCodeUnits(left.source.toolId ?? '', right.source.toolId ?? '');
      if (toolDiff !== 0) return toolDiff;
      const pathDiff = compareCodeUnits(left.source.toolPath, right.source.toolPath);
      if (pathDiff !== 0) return pathDiff;
      return left.index - right.index;
    })
    .map(({ source }) => source);
}

export interface ResolvedFallback<Tool = unknown> {
  readonly key: string;
  readonly prefKey: string;
  readonly tool: Tool;
  readonly fallback: QuickFallback;
}

export interface CollectedFallbacks<Tool = unknown> {
  readonly bar: readonly ResolvedFallback<Tool>[];
  readonly row: readonly ResolvedFallback<Tool>[];
  readonly modEnter: ResolvedFallback<Tool> | undefined;
}

export const EMPTY_FALLBACKS: CollectedFallbacks<never> = {
  bar: [],
  row: [],
  modEnter: undefined,
};

export interface LauncherSectionGroup<Row> {
  readonly key: string;
  readonly title: string | null;
  readonly rows: readonly Row[];
}

export interface LauncherSection<Row> {
  readonly key: string;
  readonly title: string | null;
  readonly rows: readonly Row[];
  readonly start: number;
}

export function fallbackKey(toolPath: string, fallbackId: string): string {
  return `${toolPath}/fallback/${fallbackId}`;
}

export function fallbackPreferenceKey(
  identity: {
    readonly packageId?: string | undefined;
    readonly toolId?: string | undefined;
    readonly toolPath?: string | undefined;
  },
  fallbackId: string,
): string {
  const pkg = identity.packageId?.trim();
  const tool = identity.toolId?.trim();
  if (pkg && tool) {
    return `${encodeURIComponent(pkg)}/${encodeURIComponent(tool)}/${encodeURIComponent(fallbackId)}`;
  }
  if (pkg) {
    return `${encodeURIComponent(pkg)}/${encodeURIComponent(fallbackId)}`;
  }
  const path = identity.toolPath?.trim() ?? '';
  return `${path}/fallback/${encodeURIComponent(fallbackId)}`;
}

function normalizeKeyList(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const seen = new Set<string>();
  const normalized: string[] = [];
  for (const item of value) {
    if (typeof item !== 'string') continue;
    const trimmed = item.trim();
    if (trimmed.length === 0 || seen.has(trimmed)) continue;
    seen.add(trimmed);
    normalized.push(trimmed);
  }
  return normalized;
}

export function parseFallbackPrefs(raw: string | null | undefined): FallbackPrefs {
  if (raw === null || raw === undefined || raw.trim() === '') {
    return DEFAULT_FALLBACK_PREFS;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return DEFAULT_FALLBACK_PREFS;
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return DEFAULT_FALLBACK_PREFS;
  }
  const record = parsed as Record<string, unknown>;
  if (record.version !== FALLBACK_PREFS_VERSION) {
    return DEFAULT_FALLBACK_PREFS;
  }
  return {
    version: FALLBACK_PREFS_VERSION,
    order: normalizeKeyList(record.order),
    disabled: normalizeKeyList(record.disabled),
  };
}

export function serializeFallbackPrefs(prefs: FallbackPrefs): string {
  return JSON.stringify({
    version: FALLBACK_PREFS_VERSION,
    order: normalizeKeyList(prefs.order),
    disabled: normalizeKeyList(prefs.disabled),
  });
}

export function orderFallbackEntries<Entry extends { readonly prefKey: string }>(
  entries: readonly Entry[],
  order: readonly string[],
): Entry[] {
  if (entries.length <= 1 || order.length === 0) {
    return [...entries];
  }
  const rank = new Map<string, number>();
  for (const key of order) {
    if (!rank.has(key)) rank.set(key, rank.size);
  }
  return entries
    .map((entry, index) => ({ entry, index, rank: rank.get(entry.prefKey) }))
    .sort((left, right) => {
      if (left.rank !== undefined && right.rank !== undefined) {
        return left.rank - right.rank || left.index - right.index;
      }
      if (left.rank !== undefined) return -1;
      if (right.rank !== undefined) return 1;
      return left.index - right.index;
    })
    .map(({ entry }) => entry);
}

export function applyFallbackPrefs<Tool>(
  collected: CollectedFallbacks<Tool>,
  prefs: FallbackPrefs,
): CollectedFallbacks<Tool> {
  const disabledSet = new Set(prefs.disabled);
  const enabledRows =
    disabledSet.size === 0
      ? collected.row
      : collected.row.filter((entry) => !disabledSet.has(entry.prefKey));
  const orderedRows = orderFallbackEntries(enabledRows, prefs.order);

  let modEnter = collected.modEnter;
  if (
    modEnter !== undefined &&
    (modEnter.fallback.placement ?? 'bar') === 'row' &&
    disabledSet.has(modEnter.prefKey)
  ) {
    modEnter =
      collected.bar.find((entry) => entry.fallback.shortcut === 'mod+enter') ??
      orderedRows.find((entry) => entry.fallback.shortcut === 'mod+enter');
  }

  return {
    bar: collected.bar,
    row: orderedRows,
    modEnter,
  };
}

export function moveFallbackItem(
  order: readonly string[],
  key: string,
  direction: FallbackMoveDirection,
): string[] {
  const index = order.indexOf(key);
  if (index === -1) return [...order];
  const target = direction === 'up' ? index - 1 : index + 1;
  if (target < 0 || target >= order.length) return [...order];
  const next = [...order];
  const current = next[index]!;
  next[index] = next[target]!;
  next[target] = current;
  return next;
}

function sameStringOrder(left: readonly string[], right: readonly string[]): boolean {
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i += 1) {
    if (left[i] !== right[i]) return false;
  }
  return true;
}

export function reorderVisibleFallbackKeys(
  currentOrder: readonly string[],
  visibleKeys: readonly string[],
  defaultKeys: readonly string[],
  key: string,
  direction: FallbackMoveDirection,
): string[] {
  const movedVisible = moveFallbackItem(visibleKeys, key, direction);
  if (sameStringOrder(movedVisible, visibleKeys)) {
    return [...currentOrder];
  }
  const visibleSet = new Set(movedVisible);
  const hiddenKeys = currentOrder.filter((entry) => !visibleSet.has(entry));
  if (hiddenKeys.length === 0 && sameStringOrder(movedVisible, defaultKeys)) {
    return [];
  }
  return [...movedVisible, ...hiddenKeys];
}

export function toggleFallbackDisabled(
  disabled: readonly string[],
  key: string,
  enabled?: boolean,
): string[] {
  const normalized = normalizeKeyList(disabled);
  const exists = normalized.includes(key);
  const shouldDisable = enabled === undefined ? !exists : !enabled;
  if (shouldDisable) {
    return exists ? normalized : [...normalized, key];
  }
  return exists ? normalized.filter((item) => item !== key) : normalized;
}

export function hasCustomFallbackOrder(
  prefs: FallbackPrefs,
  defaultKeys?: readonly string[],
): boolean {
  if (prefs.order.length === 0) return false;
  if (defaultKeys === undefined) return true;
  if (defaultKeys.length <= 1) return false;
  const ordered = orderFallbackEntries(
    defaultKeys.map((prefKey) => ({ prefKey })),
    prefs.order,
  ).map((entry) => entry.prefKey);
  return !sameStringOrder(ordered, defaultKeys);
}

export function resetFallbackOrder(prefs: FallbackPrefs): FallbackPrefs {
  return {
    version: FALLBACK_PREFS_VERSION,
    order: [],
    disabled: [...prefs.disabled],
  };
}

export function resetFallbackPrefs(): FallbackPrefs {
  return DEFAULT_FALLBACK_PREFS;
}

export function sameFallbackPrefs(left: FallbackPrefs, right: FallbackPrefs): boolean {
  return (
    left.version === right.version &&
    sameStringOrder(left.order, right.order) &&
    sameStringOrder(left.disabled, right.disabled)
  );
}

export interface FallbackPrefsStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export type FallbackPrefsOp = (base: FallbackPrefs) => FallbackPrefs;

export interface FallbackPrefsBridgeState {
  prefs: FallbackPrefs;
  hydrated: boolean;
  loading: Promise<void> | null;
  saving: Promise<void>;
  failure: unknown;
  writeToken: number;
  hydrationEpoch: number;
  pendingOps: FallbackPrefsOp[];
  listeners: Set<() => void>;
}

export function createFallbackPrefsBridgeState(): FallbackPrefsBridgeState {
  return {
    prefs: DEFAULT_FALLBACK_PREFS,
    hydrated: false,
    loading: null,
    saving: Promise.resolve(),
    failure: null,
    writeToken: 0,
    hydrationEpoch: 0,
    pendingOps: [],
    listeners: new Set(),
  };
}

export interface FallbackPrefsController {
  readonly state: FallbackPrefsBridgeState;
  hydrate(): Promise<void>;
  subscribe(listener: () => void): () => void;
  toggle(key: string): void;
  setEnabled(key: string, enabled: boolean): void;
  move(defaultKeys: readonly string[], key: string, direction: FallbackMoveDirection): void;
  resetOrder(): void;
  resetAll(): void;
  whenIdle(): Promise<void>;
}

export function createFallbackPrefsController(
  storage: FallbackPrefsStorage,
  state: FallbackPrefsBridgeState = createFallbackPrefsBridgeState(),
): FallbackPrefsController {
  const emit = () => {
    for (const listener of [...state.listeners]) {
      try {
        listener();
      } catch {
        // Isolate listener errors across bundle boundaries.
      }
    }
  };

  const enqueueWrite = (next: FallbackPrefs) => {
    const token = ++state.writeToken;
    const serialized = serializeFallbackPrefs(next);
    state.saving = state.saving.then(async () => {
      try {
        await storage.setItem(FALLBACK_PREFS_STORAGE_KEY, serialized);
        if (token === state.writeToken && state.failure !== null) {
          state.failure = null;
          emit();
        }
      } catch (reason) {
        if (token === state.writeToken) {
          state.failure = reason;
          emit();
        }
      }
    });
  };

  const hydrate = (): Promise<void> => {
    if (state.hydrated) return Promise.resolve();
    if (state.loading) return state.loading;
    const epoch = state.hydrationEpoch;
    const run = storage
      .getItem(FALLBACK_PREFS_STORAGE_KEY)
      .then((raw) => {
        if (epoch !== state.hydrationEpoch) return;
        const diskPrefs = parseFallbackPrefs(raw);
        const queued = state.pendingOps.splice(0);
        let next = diskPrefs;
        for (const op of queued) {
          next = op(next);
        }
        const prefsChanged = !sameFallbackPrefs(state.prefs, next);
        const hadFailure = state.failure !== null;
        state.hydrated = true;
        state.loading = null;
        state.prefs = next;
        state.failure = null;
        if (prefsChanged || hadFailure) emit();
        if (!sameFallbackPrefs(diskPrefs, next)) {
          enqueueWrite(next);
        }
      })
      .catch((reason) => {
        if (epoch !== state.hydrationEpoch) return;
        state.loading = null;
        state.pendingOps.length = 0;
        state.failure = reason;
        emit();
      });
    state.loading = run;
    return run;
  };

  const applyOp = (op: FallbackPrefsOp) => {
    if (!state.hydrated) {
      state.pendingOps.push(op);
      void hydrate();
      return;
    }
    const next = op(state.prefs);
    if (sameFallbackPrefs(state.prefs, next)) return;
    state.prefs = next;
    emit();
    enqueueWrite(next);
  };

  return {
    state,
    hydrate,
    subscribe(listener) {
      state.listeners.add(listener);
      return () => {
        state.listeners.delete(listener);
      };
    },
    toggle(key) {
      applyOp((current) => ({
        version: FALLBACK_PREFS_VERSION,
        order: current.order,
        disabled: toggleFallbackDisabled(current.disabled, key),
      }));
    },
    setEnabled(key, enabled) {
      applyOp((current) => ({
        version: FALLBACK_PREFS_VERSION,
        order: current.order,
        disabled: toggleFallbackDisabled(current.disabled, key, enabled),
      }));
    },
    move(defaultKeys, key, direction) {
      const defaultsSnapshot = [...defaultKeys];
      applyOp((current) => {
        const visibleKeys = orderFallbackEntries(
          defaultsSnapshot.map((prefKey) => ({ prefKey })),
          current.order,
        ).map((entry) => entry.prefKey);
        const nextOrder = reorderVisibleFallbackKeys(
          current.order,
          visibleKeys,
          defaultsSnapshot,
          key,
          direction,
        );
        return {
          version: FALLBACK_PREFS_VERSION,
          order: nextOrder,
          disabled: current.disabled,
        };
      });
    },
    resetOrder() {
      applyOp((current) => resetFallbackOrder(current));
    },
    resetAll() {
      const wasHydrated = state.hydrated;
      state.hydrationEpoch += 1;
      state.pendingOps.length = 0;
      state.hydrated = true;
      state.loading = null;
      if (
        wasHydrated &&
        sameFallbackPrefs(state.prefs, DEFAULT_FALLBACK_PREFS) &&
        state.failure === null
      ) {
        return;
      }
      state.prefs = DEFAULT_FALLBACK_PREFS;
      state.failure = null;
      emit();
      enqueueWrite(DEFAULT_FALLBACK_PREFS);
    },
    async whenIdle() {
      for (;;) {
        const pendingLoad = state.loading;
        const pendingSave = state.saving;
        if (pendingLoad) await pendingLoad;
        await pendingSave;
        if (state.loading === null && state.saving === pendingSave) return;
      }
    },
  };
}

export function formatFallbackQuery(query: string): string {
  return query.replace(/\s+/gu, ' ').trim();
}

export function normalizeFallbackDetail(detail: string | undefined): string | undefined {
  if (detail === undefined) return undefined;
  const normalized = detail.replace(/\s+/gu, ' ').trim();
  return normalized.length > 0 ? normalized : undefined;
}

export function collectFallbacks<Tool>(
  sources: readonly FallbackSource<Tool>[],
  query: string,
): CollectedFallbacks<Tool> {
  const seen = new Set<string>();
  const bar: ResolvedFallback<Tool>[] = [];
  const row: ResolvedFallback<Tool>[] = [];
  let modEnter: ResolvedFallback<Tool> | undefined;

  for (const source of sortFallbackSources(sources)) {
    const provided = source.fallbacks?.(query);
    if (!provided || provided.length === 0) continue;
    for (const fallback of provided) {
      const key = fallbackKey(source.toolPath, fallback.id);
      if (seen.has(key)) continue;
      seen.add(key);
      const entry: ResolvedFallback<Tool> = {
        key,
        prefKey: fallbackPreferenceKey(source, fallback.id),
        tool: source.tool,
        fallback,
      };
      if ((fallback.placement ?? 'bar') === 'row') row.push(entry);
      else bar.push(entry);
      if (modEnter === undefined && fallback.shortcut === 'mod+enter') {
        modEnter = entry;
      }
    }
  }

  return { bar, row, modEnter };
}

export function packLauncherSections<Row>(
  groups: readonly LauncherSectionGroup<Row>[],
): LauncherSection<Row>[] {
  let start = 0;
  const sections: LauncherSection<Row>[] = [];
  for (const group of groups) {
    if (group.rows.length === 0) continue;
    sections.push({
      key: group.key,
      title: group.title,
      rows: group.rows,
      start,
    });
    start += group.rows.length;
  }
  return sections;
}

export function buildSearchSections<Row>(options: {
  results: readonly Row[];
  fallbacks: readonly Row[];
  fallbackTitle: string;
}): LauncherSection<Row>[] {
  return packLauncherSections([
    { key: 'results', title: null, rows: options.results },
    { key: 'fallbacks', title: options.fallbackTitle, rows: options.fallbacks },
  ]);
}
