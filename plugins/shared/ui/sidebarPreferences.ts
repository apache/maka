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
import { SECOND_MIN, WORKBENCH_CELL } from '../sideCardLayout';
import {
  SIDEBAR_PREFERENCES_STORAGE_KEY,
  loadSidebarPreferencesFromStorage,
  sidebarDefaults,
  type SidebarPreferences,
  type SidebarSortMode,
} from '../sidebarPreferencesCore';

export type { SidebarSortMode };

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

export function createSidebarPreferencesOwner(
  store: Pick<typeof Storage, 'getItem' | 'setItem'> = Storage,
  isSupported: boolean = platform.idiom !== 'terminal',
) {
  const values = signal<Partial<SidebarPreferences>>({});
  let loading: Promise<void> | undefined;
  let saving: Promise<void> | null = null;
  let queued = false;

  const initialize = () => {
    if (!isSupported) return Promise.resolve();
    return (loading ??= loadSidebarPreferencesFromStorage(store).then(
      (saved) => {
        values.update((changes) => ({ ...saved, ...changes }));
      },
      (reason) => {
        loading = undefined;
        throw reason;
      },
    ));
  };
  const update = (change: Partial<SidebarPreferences>) => {
    values.update((current) => ({ ...current, ...change }));
    queued = true;
    if (saving) return;
    saving = (async () => {
      try {
        await initialize();
        while (queued) {
          queued = false;
          try {
            await store.setItem(SIDEBAR_PREFERENCES_STORAGE_KEY, JSON.stringify(values()));
          } catch (reason) {
            if (!queued) throw reason;
            console.error('Saving sidebar preferences', reason);
          }
        }
      } finally {
        saving = null;
      }
    })();
    void saving.catch((reason) => console.error('Saving sidebar preferences', reason));
  };

  return {
    layout: createSidebarPreference(store),
    stage: createStagePreference(store),
    sortMode: () => values().sortMode ?? sidebarDefaults.sortMode,
    setSortMode(sortMode: SidebarSortMode) {
      if (sortMode !== values().sortMode) update({ sortMode });
    },
    conversationsCollapsed: () =>
      values().conversationsCollapsed ?? sidebarDefaults.conversationsCollapsed,
    setConversationsCollapsed(conversationsCollapsed: boolean) {
      if (conversationsCollapsed !== values().conversationsCollapsed)
        update({ conversationsCollapsed });
    },
    whenIdle: () => saving ?? Promise.resolve(),
    initialize,
  };
}

// Independent UI bundles share the window owner, including its in-flight reads and writes.
const OWNER = Symbol.for('maka.sidebarPreferences');
const shared = globalThis as {
  [OWNER]?: ReturnType<typeof createSidebarPreferencesOwner>;
};
export const sidebarPreferences = (shared[OWNER] ??= createSidebarPreferencesOwner());
export const initializeSidebarPreferences = () =>
  sidebarPreferences
    .initialize()
    .catch((reason) => console.error('Loading sidebar preferences', reason));
