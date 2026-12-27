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

export type SidebarFeature = 'baka' | 'automations' | 'rooms';
export type SidebarSortMode = 'project' | 'group' | 'time';

export const SIDEBAR_PREFERENCES_STORAGE_KEY = 'sidebar-preferences';
export const ALL_SIDEBAR_FEATURES: readonly SidebarFeature[] = ['baka', 'automations', 'rooms'];
export const DEFAULT_PINNED_SIDEBAR_FEATURES: readonly SidebarFeature[] = ['baka', 'automations'];

const VALID_FEATURES = new Set<string>(ALL_SIDEBAR_FEATURES);
const VALID_SORT_MODES = new Set<string>(['project', 'group', 'time']);

export interface SidebarPreferenceStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export function normalizePinnedSidebarFeatures(raw: unknown): SidebarFeature[] {
  if (!Array.isArray(raw)) return [...DEFAULT_PINNED_SIDEBAR_FEATURES];
  const seen = new Set<SidebarFeature>();
  for (const entry of raw) {
    if (typeof entry === 'string' && VALID_FEATURES.has(entry)) {
      seen.add(entry as SidebarFeature);
    }
  }
  return ALL_SIDEBAR_FEATURES.filter((feature) => seen.has(feature));
}

export function migratePinnedSidebarFeatures(raw: unknown): {
  value: SidebarFeature[];
  migrated: boolean;
} {
  if (!Array.isArray(raw)) {
    return { value: [...DEFAULT_PINNED_SIDEBAR_FEATURES], migrated: false };
  }
  let migrated = false;
  const upgraded = raw.map((entry) => {
    if (entry === 'bot') {
      migrated = true;
      return 'baka';
    }
    return entry;
  });
  return {
    value: normalizePinnedSidebarFeatures(upgraded),
    migrated,
  };
}

export function normalizeSidebarSortMode(raw: unknown): SidebarSortMode {
  return typeof raw === 'string' && VALID_SORT_MODES.has(raw)
    ? (raw as SidebarSortMode)
    : 'project';
}

export function toggleSidebarFeature(
  current: readonly SidebarFeature[],
  feature: SidebarFeature,
): SidebarFeature[] {
  const next = new Set(current);
  if (!next.delete(feature)) next.add(feature);
  return ALL_SIDEBAR_FEATURES.filter((item) => next.has(item));
}

export async function loadSidebarPreferencesFromStorage(
  store: SidebarPreferenceStorage,
  defaults: { pinnedFeatures: SidebarFeature[]; sortMode: SidebarSortMode } = {
    pinnedFeatures: [...DEFAULT_PINNED_SIDEBAR_FEATURES],
    sortMode: 'project',
  },
): Promise<{
  pinnedFeatures?: SidebarFeature[];
  sortMode?: SidebarSortMode;
  migrated: boolean;
}> {
  const raw = await store.getItem(SIDEBAR_PREFERENCES_STORAGE_KEY);
  if (!raw) return { migrated: false };
  const parsed = JSON.parse(raw) as Record<string, unknown>;
  if (!parsed || typeof parsed !== 'object') return { migrated: false };
  let migrated = false;
  let nextPinned: SidebarFeature[] | undefined;
  let nextSort: SidebarSortMode | undefined;
  if ('pinnedFeatures' in parsed) {
    const res = migratePinnedSidebarFeatures(parsed.pinnedFeatures);
    nextPinned = res.value;
    migrated = res.migrated;
  }
  if ('sortMode' in parsed) {
    nextSort = normalizeSidebarSortMode(parsed.sortMode);
  }
  if (migrated) {
    await store
      .setItem(
        SIDEBAR_PREFERENCES_STORAGE_KEY,
        JSON.stringify({
          pinnedFeatures: nextPinned ?? defaults.pinnedFeatures,
          sortMode: nextSort ?? defaults.sortMode,
        }),
      )
      .catch(() => undefined);
  }
  return {
    ...(nextPinned !== undefined ? { pinnedFeatures: nextPinned } : {}),
    ...(nextSort !== undefined ? { sortMode: nextSort } : {}),
    migrated,
  };
}
