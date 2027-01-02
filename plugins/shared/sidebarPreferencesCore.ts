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

export type SidebarSortMode = 'project' | 'group' | 'time';

export const SIDEBAR_PREFERENCES_STORAGE_KEY = 'sidebar-preferences';
export type SidebarPreferences = {
  sortMode: SidebarSortMode;
  conversationsCollapsed: boolean;
};

export const sidebarDefaults: SidebarPreferences = {
  sortMode: 'project',
  conversationsCollapsed: false,
};

export interface SidebarPreferenceStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export async function loadSidebarPreferencesFromStorage(
  store: SidebarPreferenceStorage,
): Promise<SidebarPreferences> {
  const raw = await store.getItem(SIDEBAR_PREFERENCES_STORAGE_KEY);
  if (raw === null) return sidebarDefaults;
  let saved: Partial<SidebarPreferences> | null;
  try {
    saved = JSON.parse(raw);
  } catch (reason) {
    if (!(reason instanceof SyntaxError)) throw reason;
    saved = sidebarDefaults;
  }
  const mode = saved?.sortMode;
  const preferences: SidebarPreferences = {
    sortMode: mode === 'group' || mode === 'time' ? mode : 'project',
    conversationsCollapsed: saved?.conversationsCollapsed === true,
  };
  const current = JSON.stringify(preferences);
  if (current !== raw) await store.setItem(SIDEBAR_PREFERENCES_STORAGE_KEY, current);
  return preferences;
}
