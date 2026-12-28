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

export interface InputSourceInfo {
  readonly id: string;
  readonly name: string;
}

export interface InputSourceChoice {
  readonly value: string;
  readonly title: string;
}

export interface InputSourceStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface InputSourceStateCell<T> {
  get(): T;
  set(next: T): void;
}

export interface InputSourceHost {
  listInputSources(): Promise<readonly InputSourceInfo[]>;
  currentInputSource(): Promise<string | null>;
  selectInputSource(id: string): Promise<boolean>;
  isApplicationActive?(): Promise<boolean>;
}

export const INPUT_SOURCE_STORAGE_KEYS = {
  mainWindow: 'maka.input-source.main-window',
  quickLauncher: 'maka.input-source.quick-launcher',
} as const;

export const KEEP_INPUT_SOURCE_VALUE = '';
export const MAX_INPUT_SOURCE_ID_LENGTH = 256;

const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;

export function normalizeInputSourceId(raw: unknown): string | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed === 'keep') return null;
  if (trimmed.length > MAX_INPUT_SOURCE_ID_LENGTH || CONTROL_CHAR_RE.test(trimmed)) return null;
  return trimmed;
}

export function supportsInputSourceSwitching(os: string, desktop: boolean, idiom: string): boolean {
  return os === 'macos' && desktop && idiom !== 'terminal';
}

export function sanitizeInputSources(
  sources: readonly InputSourceInfo[],
): readonly InputSourceInfo[] {
  const seen = new Set<string>();
  const out: InputSourceInfo[] = [];
  for (const source of sources) {
    const id = normalizeInputSourceId(source.id);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    const name = typeof source.name === 'string' && source.name.trim() ? source.name.trim() : id;
    out.push({ id, name });
  }
  return out;
}

export function buildInputSourceChoices(
  sources: readonly InputSourceInfo[],
  selectedId: string | null,
  labels: { readonly keep: string; readonly unavailable: string },
): InputSourceChoice[] {
  const choices: InputSourceChoice[] = [{ value: KEEP_INPUT_SOURCE_VALUE, title: labels.keep }];
  const seen = new Set<string>();
  for (const source of sanitizeInputSources(sources)) {
    seen.add(source.id);
    choices.push({ value: source.id, title: source.name });
  }
  const current = normalizeInputSourceId(selectedId);
  if (current && !seen.has(current)) {
    choices.push({ value: current, title: `${current} (${labels.unavailable})` });
  }
  return choices;
}

export function resolveInputSourceLabel(
  value: unknown,
  sources: readonly InputSourceInfo[],
  keepLabel: string,
): string {
  const id = normalizeInputSourceId(value);
  if (!id) return keepLabel;
  return sources.find((source) => source.id === id)?.name ?? id;
}

export interface CreateInputSourceStoreOptions {
  readonly storage: InputSourceStorage;
  readonly supported: boolean;
  readonly createCell: <T>(initial: T) => InputSourceStateCell<T>;
  readonly host: InputSourceHost;
  readonly onQuickLauncherLocalChange?: () => void;
}

interface SavedLauncherSource {
  readonly previousId: string;
  readonly appliedId: string;
}

export function createInputSourceStore(options: CreateInputSourceStoreOptions) {
  const mainWindowCell = options.createCell<string | null>(null);
  const quickLauncherCell = options.createCell<string | null>(null);
  const sourcesCell = options.createCell<readonly InputSourceInfo[]>([]);

  let mainWindowDirty = false;
  let quickLauncherDirty = false;
  let initPromise: Promise<void> | null = null;

  let mainWindowFocused = false;
  let mainWindowNeedsSwitch = true;
  let mainWindowGeneration = 0;

  let launcherSessionActive = false;
  let launcherGeneration = 0;
  let savedBeforeLauncher: SavedLauncherSource | null = null;

  let queue: Promise<void> = Promise.resolve();

  const enqueue = (task: () => Promise<void>): void => {
    queue = queue.then(task, task).catch(() => {});
  };

  const safeCurrentInputSource = async (): Promise<string | null> => {
    try {
      return normalizeInputSourceId(await options.host.currentInputSource());
    } catch {
      return null;
    }
  };

  const safeSelectInputSource = async (id: string): Promise<boolean> => {
    try {
      return Boolean(await options.host.selectInputSource(id));
    } catch {
      return false;
    }
  };

  const safeIsApplicationActive = async (): Promise<boolean> => {
    if (!options.host.isApplicationActive) return false;
    try {
      return Boolean(await options.host.isApplicationActive());
    } catch {
      return false;
    }
  };

  const refreshSources = async (): Promise<readonly InputSourceInfo[]> => {
    if (!options.supported) {
      sourcesCell.set([]);
      return [];
    }
    try {
      const list = sanitizeInputSources(await options.host.listInputSources());
      sourcesCell.set(list);
      return list;
    } catch {
      return sourcesCell.get();
    }
  };

  const initialize = (): Promise<void> => {
    if (!options.supported) {
      mainWindowCell.set(null);
      quickLauncherCell.set(null);
      sourcesCell.set([]);
      return Promise.resolve();
    }
    if (initPromise) return initPromise;
    initPromise = Promise.all([
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.mainWindow).catch(() => null),
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.quickLauncher).catch(() => null),
      refreshSources(),
    ]).then(([storedMain, storedQuick]) => {
      if (!mainWindowDirty) {
        mainWindowCell.set(normalizeInputSourceId(storedMain));
      }
      if (!quickLauncherDirty) {
        quickLauncherCell.set(normalizeInputSourceId(storedQuick));
      }
    });
    return initPromise;
  };

  const setMainWindow = async (next: string | null): Promise<void> => {
    if (!options.supported) return;
    const normalized = normalizeInputSourceId(next);
    mainWindowDirty = true;
    mainWindowCell.set(normalized);
    await options.storage.setItem(
      INPUT_SOURCE_STORAGE_KEYS.mainWindow,
      normalized ?? KEEP_INPUT_SOURCE_VALUE,
    );
  };

  const setQuickLauncher = async (next: string | null): Promise<void> => {
    if (!options.supported) return;
    const normalized = normalizeInputSourceId(next);
    quickLauncherDirty = true;
    quickLauncherCell.set(normalized);
    await options.storage.setItem(
      INPUT_SOURCE_STORAGE_KEYS.quickLauncher,
      normalized ?? KEEP_INPUT_SOURCE_VALUE,
    );
    options.onQuickLauncherLocalChange?.();
  };

  const syncQuickLauncherFromExternal = (next: string | null): void => {
    if (!options.supported) return;
    quickLauncherDirty = true;
    quickLauncherCell.set(normalizeInputSourceId(next));
  };

  const onMainWindowFocus = (): void => {
    if (!options.supported) return;
    const gen = ++mainWindowGeneration;
    mainWindowFocused = true;
    enqueue(async () => {
      if (gen !== mainWindowGeneration || !mainWindowFocused) return;
      if (!mainWindowNeedsSwitch) return;
      mainWindowNeedsSwitch = false;

      const target = mainWindowCell.get();
      if (!target) return;

      const current = await safeCurrentInputSource();
      if (gen !== mainWindowGeneration || !mainWindowFocused) return;
      if (current === target) {
        savedBeforeLauncher = null;
        return;
      }
      const ok = await safeSelectInputSource(target);
      if (ok) {
        savedBeforeLauncher = null;
      }
    });
  };

  const onMainWindowBlur = (): void => {
    if (!options.supported) return;
    mainWindowGeneration += 1;
    mainWindowFocused = false;
    enqueue(async () => {
      if (mainWindowFocused) return;
      const active = await safeIsApplicationActive();
      if (!active && !mainWindowFocused) {
        mainWindowNeedsSwitch = true;
      }
    });
  };

  const onQuickLauncherFocus = (): void => {
    if (!options.supported) return;
    if (launcherSessionActive) return;
    launcherSessionActive = true;
    const gen = ++launcherGeneration;
    enqueue(async () => {
      if (gen !== launcherGeneration || !launcherSessionActive) return;
      const target = quickLauncherCell.get();
      if (!target) return;

      const current = await safeCurrentInputSource();
      if (gen !== launcherGeneration || !launcherSessionActive) return;
      if (!current || current === target) return;

      const ok = await safeSelectInputSource(target);
      if (ok) {
        savedBeforeLauncher = { previousId: current, appliedId: target };
      }
    });
  };

  const onQuickLauncherBlur = (): void => {
    if (!options.supported) return;
    enqueue(async () => {
      if (mainWindowFocused) return;
      const active = await safeIsApplicationActive();
      if (!active && !mainWindowFocused) {
        mainWindowNeedsSwitch = true;
      }
    });
  };

  const onQuickLauncherClose = (): void => {
    if (!options.supported) return;
    launcherGeneration += 1;
    const wasActive = launcherSessionActive;
    launcherSessionActive = false;
    enqueue(async () => {
      const saved = savedBeforeLauncher;
      savedBeforeLauncher = null;
      if (saved && wasActive) {
        const current = await safeCurrentInputSource();
        if (current === saved.appliedId) {
          await safeSelectInputSource(saved.previousId);
        }
      }
      if (!mainWindowFocused) {
        const active = await safeIsApplicationActive();
        if (!active && !mainWindowFocused) {
          mainWindowNeedsSwitch = true;
        }
      }
    });
  };

  return {
    supported: options.supported,
    mainWindow: () => mainWindowCell.get(),
    quickLauncher: () => quickLauncherCell.get(),
    sources: () => sourcesCell.get(),
    initialize,
    refreshSources,
    setMainWindow,
    setQuickLauncher,
    syncQuickLauncherFromExternal,
    onMainWindowFocus,
    onMainWindowBlur,
    onQuickLauncherFocus,
    onQuickLauncherBlur,
    onQuickLauncherClose,
    flush: () => queue,
  };
}
