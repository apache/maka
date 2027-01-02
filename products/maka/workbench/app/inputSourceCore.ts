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
  removeItem(key: string): Promise<void>;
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
  if (!trimmed) return null;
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

// A reloaded bundle can reuse the existing store. Serialize the launcher key
// across module instances in the same isolate, through external notification.
const LAUNCHER_QUEUE = Symbol.for('maka.inputSourcePreferences.launcherWrites');

export function enqueueLauncherPreference<T>(work: () => Promise<T>): Promise<T> {
  const shared = globalThis as { [LAUNCHER_QUEUE]?: Promise<void> };
  const result = (shared[LAUNCHER_QUEUE] ?? Promise.resolve()).then(work);
  shared[LAUNCHER_QUEUE] = result.then(
    () => {},
    () => {},
  );
  return result;
}

async function savePreference(storage: InputSourceStorage, key: string, value: string) {
  const before = await storage.getItem(key);
  try {
    await storage.setItem(key, value);
  } catch (reason) {
    // NSH can reject a flush after changing the in-memory value.
    try {
      if (before !== value && (await storage.getItem(key)) === value) {
        if (before === null) await storage.removeItem(key);
        else await storage.setItem(key, before);
      }
    } catch (rollback) {
      throw new AggregateError([reason, rollback], 'Input source write and rollback failed');
    }
    throw reason;
  }
}

export function createInputSourceStore(options: CreateInputSourceStoreOptions) {
  const preference = (key: string, notify?: () => void) => {
    const cell = options.createCell<string | null>(null);
    let committed: string | null = null;
    let dirty = false;
    let pending = 0;
    let writes = Promise.resolve();

    return {
      get: () => cell.get(),
      initialize(raw: string | null) {
        if (dirty) return;
        committed = normalizeInputSourceId(raw);
        if (!pending) cell.set(committed);
      },
      sync(raw: string | null) {
        if (!options.supported) return;
        dirty = true;
        committed = normalizeInputSourceId(raw);
        if (!pending) cell.set(committed);
      },
      set(raw: string | null): Promise<void> {
        if (!options.supported) return Promise.resolve();
        const next = normalizeInputSourceId(raw);
        pending += 1;
        cell.set(next);
        const save = async () => {
          try {
            await savePreference(options.storage, key, next ?? KEEP_INPUT_SOURCE_VALUE);
            dirty = true;
            committed = next;
            notify?.();
          } finally {
            pending -= 1;
            if (!pending) cell.set(committed);
          }
        };
        const result =
          key === INPUT_SOURCE_STORAGE_KEYS.quickLauncher
            ? enqueueLauncherPreference(save)
            : writes.then(save);
        writes = result.catch((reason) => console.error('Saving input source', reason));
        return result;
      },
    };
  };
  const mainWindowCell = preference(INPUT_SOURCE_STORAGE_KEYS.mainWindow);
  const quickLauncherCell = preference(
    INPUT_SOURCE_STORAGE_KEYS.quickLauncher,
    options.onQuickLauncherLocalChange,
  );
  const sourcesCell = options.createCell<readonly InputSourceInfo[]>([]);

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
      sourcesCell.set([]);
      return Promise.resolve();
    }
    if (initPromise) return initPromise;
    initPromise = Promise.all([
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.mainWindow).catch(() => null),
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.quickLauncher).catch(() => null),
      refreshSources(),
    ]).then(([storedMain, storedQuick]) => {
      mainWindowCell.initialize(storedMain);
      quickLauncherCell.initialize(storedQuick);
    });
    return initPromise;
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
  };

  const onApplicationDeactivate = (): void => {
    if (!options.supported) return;
    mainWindowNeedsSwitch = true;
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
    launcherGeneration += 1;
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
    });
  };

  return {
    supported: options.supported,
    mainWindow: () => mainWindowCell.get(),
    quickLauncher: () => quickLauncherCell.get(),
    sources: () => sourcesCell.get(),
    initialize,
    refreshSources,
    setMainWindow: mainWindowCell.set,
    setQuickLauncher: quickLauncherCell.set,
    syncQuickLauncherFromExternal: quickLauncherCell.sync,
    onMainWindowFocus,
    onMainWindowBlur,
    onApplicationDeactivate,
    onQuickLauncherFocus,
    onQuickLauncherBlur,
    onQuickLauncherClose,
    flush: () => queue,
  };
}
