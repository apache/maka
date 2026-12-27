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

import { platform, signal, Storage } from 'nsh';
import { SECOND_MIN, WORKBENCH_CELL } from './sideCardLayout';
import {
  ALL_SIDEBAR_FEATURES,
  DEFAULT_PINNED_SIDEBAR_FEATURES,
  SIDEBAR_PREFERENCES_STORAGE_KEY,
  loadSidebarPreferencesFromStorage,
  migratePinnedSidebarFeatures,
  normalizePinnedSidebarFeatures,
  normalizeSidebarSortMode,
  toggleSidebarFeature,
  type SidebarFeature,
  type SidebarSortMode,
} from './sidebarPreferencesCore';

export {
  ALL_SIDEBAR_FEATURES,
  DEFAULT_PINNED_SIDEBAR_FEATURES,
  migratePinnedSidebarFeatures,
  normalizePinnedSidebarFeatures,
  normalizeSidebarSortMode,
  toggleSidebarFeature,
  type SidebarFeature,
  type SidebarSortMode,
};

export function createSidebarPreference(store: Pick<typeof Storage, 'getItem' | 'setItem'>) {
  const expanded = signal(true);
  let key = 'workbench.sidebar.desktop';
  let revision = 0;
  return {
    expanded: () => expanded(),
    async load(account: string) {
      const read = ++revision;
      key = `workbench.sidebar.${account}`;
      try {
        const value = await store.getItem(key);
        if (revision === read) expanded.set(value !== 'folded');
      } catch (reason) {
        console.error('Reading sidebar preference', reason);
        if (revision === read) expanded.set(true);
      }
    },
    set(value: boolean) {
      ++revision;
      expanded.set(value);
      return store.setItem(key, value ? 'open' : 'folded');
    },
  };
}

export function createStagePreference(store: Pick<typeof Storage, 'getItem' | 'setItem'>) {
  const defaults = { open: false, width: 62 * WORKBENCH_CELL };
  const value = signal(defaults);
  let key = 'workbench.stage.desktop';
  let revision = 0;
  return {
    value,
    async load(account: string) {
      const read = ++revision;
      key = `workbench.stage.${account}`;
      try {
        const raw = await store.getItem(key);
        if (read !== revision) return;
        const saved = raw ? JSON.parse(raw) : null;
        value.set({
          open: saved?.open === true,
          width:
            Number.isFinite(saved?.width) && saved.width >= SECOND_MIN
              ? saved.width
              : defaults.width,
        });
      } catch (reason) {
        console.error('Reading Stage preference', reason);
        if (read === revision) value.set(defaults);
      }
    },
    set(change: Partial<typeof defaults>) {
      ++revision;
      const next = { ...value(), ...change };
      value.set(next);
      return store
        .setItem(key, JSON.stringify(next))
        .catch((reason) => console.error('Saving Stage preference', reason));
    },
  };
}

const STORAGE_KEY = SIDEBAR_PREFERENCES_STORAGE_KEY;
type Field = 'pinnedFeatures' | 'sortMode';

export function createSidebarPreferencesOwner(
  store: Pick<typeof Storage, 'getItem' | 'setItem'> = Storage,
  isSupported: boolean = platform.idiom !== 'terminal',
) {
  const supported = isSupported;
  const pinnedFeatures = signal<SidebarFeature[]>([...DEFAULT_PINNED_SIDEBAR_FEATURES]);
  const sortMode = signal<SidebarSortMode>('project');

  const dirty = new Set<Field>();
  let loading: Promise<void> | null = null;
  let initialized = false;
  let saving: Promise<void> | null = null;
  let queued = false;

  const persist = () => {
    queued = true;
    if (saving) return;
    saving = Promise.resolve().then(async () => {
      try {
        if (loading) await loading;
        while (queued) {
          queued = false;
          const payload = JSON.stringify({
            pinnedFeatures: pinnedFeatures(),
            sortMode: sortMode(),
          });
          try {
            await store.setItem(STORAGE_KEY, payload);
          } catch {
            continue;
          }
        }
      } finally {
        saving = null;
      }
    });
  };

  return {
    layout: createSidebarPreference(store),
    stage: createStagePreference(store),
    pinnedFeatures: () => pinnedFeatures(),
    isPinned: (feature: SidebarFeature) => pinnedFeatures().includes(feature),
    sortMode: () => sortMode(),
    toggleFeature(feature: SidebarFeature) {
      dirty.add('pinnedFeatures');
      pinnedFeatures.set(toggleSidebarFeature(pinnedFeatures(), feature));
      persist();
    },
    setSortMode(mode: SidebarSortMode) {
      if (mode === sortMode()) return;
      dirty.add('sortMode');
      sortMode.set(mode);
      persist();
    },
    whenIdle: () => saving ?? Promise.resolve(),
    initialize(): Promise<void> {
      if (!supported) return Promise.resolve();
      if (initialized) return loading ?? Promise.resolve();
      initialized = true;
      loading = loadSidebarPreferencesFromStorage(store, {
        pinnedFeatures: pinnedFeatures(),
        sortMode: sortMode(),
      })
        .then((loaded) => {
          if (!dirty.has('pinnedFeatures') && loaded.pinnedFeatures !== undefined) {
            pinnedFeatures.set(loaded.pinnedFeatures);
          }
          if (!dirty.has('sortMode') && loaded.sortMode !== undefined) {
            sortMode.set(loaded.sortMode);
          }
        })
        .catch(() => undefined)
        .finally(() => {
          loading = null;
        });
      return loading;
    },
  };
}

// Independent UI bundles share the window owner, including its in-flight reads and writes.
const OWNER = Symbol.for('maka.sidebarPreferences');
const shared = globalThis as {
  [OWNER]?: ReturnType<typeof createSidebarPreferencesOwner>;
};
export const sidebarPreferences = (shared[OWNER] ??= createSidebarPreferencesOwner());
export const initializeSidebarPreferences = sidebarPreferences.initialize;
