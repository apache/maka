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

export type InputSourceMode = 'keep' | 'english' | 'chinese';

export const DEFAULT_INPUT_SOURCE_MODE: InputSourceMode = 'keep';
export const INPUT_SOURCE_MODES: readonly InputSourceMode[] = ['keep', 'english', 'chinese'];

export const INPUT_SOURCE_STORAGE_KEYS = {
  mainWindow: 'maka.input-source.main-window',
  quickLauncher: 'maka.quick-launcher.default-input-source',
} as const;

export interface InputSourceStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface InputSourceStateCell<T> {
  get(): T;
  set(next: T): void;
}

export interface NativeInputSourceEvent {
  kind:
    | 'main_window_focused'
    | 'main_window_blurred'
    | 'quick_launcher_opened'
    | 'quick_launcher_focused'
    | 'quick_launcher_closed';
  mode?: InputSourceMode | null;
  mainWindowMode?: InputSourceMode | null;
}

export function parseInputSourceMode(raw: string | null | undefined): InputSourceMode {
  if (raw === 'english' || raw === 'chinese' || raw === 'keep') {
    return raw;
  }
  return DEFAULT_INPUT_SOURCE_MODE;
}

export function supportsInputSourceSwitching(os: string, desktop: boolean, idiom: string): boolean {
  return os === 'macos' && desktop && idiom !== 'terminal';
}

export function createInputSourceStore(options: {
  storage: InputSourceStorage;
  supported: boolean;
  createCell: <T>(initial: T) => InputSourceStateCell<T>;
  dispatchEvent: (event: NativeInputSourceEvent) => Promise<void> | void;
  onQuickLauncherLocalChange?: () => void;
}) {
  const mainWindowCell = options.createCell<InputSourceMode>(DEFAULT_INPUT_SOURCE_MODE);
  const quickLauncherCell = options.createCell<InputSourceMode>(DEFAULT_INPUT_SOURCE_MODE);
  let mainWindowDirty = false;
  let quickLauncherDirty = false;
  let initPromise: Promise<void> | null = null;
  let writeQueue: Promise<void> = Promise.resolve();
  let launcherSessionActive = false;
  let mainWindowFocusTracked = false;
  let pendingClose: ReturnType<typeof setTimeout> | undefined;

  const enqueueWrite = (work: () => Promise<void>): Promise<void> => {
    const next = writeQueue.then(work, work);
    writeQueue = next.then(
      () => {},
      () => {},
    );
    return next;
  };

  const send = (event: NativeInputSourceEvent): void => {
    if (!options.supported) return;
    try {
      const result = options.dispatchEvent(event);
      if (result && typeof (result as Promise<void>).catch === 'function') {
        void (result as Promise<void>).catch(() => {});
      }
    } catch {
      // Input source switching is best-effort and must never break window lifecycle.
    }
  };

  const initialize = (): Promise<void> => {
    if (!options.supported) return Promise.resolve();
    if (initPromise) return initPromise;
    initPromise = Promise.all([
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.mainWindow),
      options.storage.getItem(INPUT_SOURCE_STORAGE_KEYS.quickLauncher),
    ])
      .then(([rawMain, rawQuick]) => {
        if (!mainWindowDirty) {
          mainWindowCell.set(parseInputSourceMode(rawMain));
        }
        if (!quickLauncherDirty) {
          quickLauncherCell.set(parseInputSourceMode(rawQuick));
        }
      })
      .catch(() => {});
    return initPromise;
  };

  const setMainWindow = (raw: InputSourceMode): Promise<void> => {
    const mode = parseInputSourceMode(raw);
    mainWindowDirty = true;
    if (mainWindowCell.get() === mode) return Promise.resolve();
    mainWindowCell.set(mode);
    if (!options.supported) return Promise.resolve();
    return enqueueWrite(() => options.storage.setItem(INPUT_SOURCE_STORAGE_KEYS.mainWindow, mode));
  };

  const setQuickLauncher = (raw: InputSourceMode): Promise<void> => {
    const mode = parseInputSourceMode(raw);
    quickLauncherDirty = true;
    if (quickLauncherCell.get() === mode) return Promise.resolve();
    quickLauncherCell.set(mode);
    if (!options.supported) return Promise.resolve();
    return enqueueWrite(async () => {
      await options.storage.setItem(INPUT_SOURCE_STORAGE_KEYS.quickLauncher, mode);
      options.onQuickLauncherLocalChange?.();
    });
  };

  const syncQuickLauncherFromExternal = (raw: InputSourceMode | null | undefined): void => {
    if (!options.supported) return;
    quickLauncherDirty = true;
    const mode = parseInputSourceMode(raw);
    if (quickLauncherCell.get() !== mode) {
      quickLauncherCell.set(mode);
    }
  };

  const finishLauncherClose = (): void => {
    if (pendingClose !== undefined) {
      clearTimeout(pendingClose);
      pendingClose = undefined;
    }
    send({ kind: 'quick_launcher_closed', mainWindowMode: mainWindowCell.get() });
  };

  const onMainWindowFocus = (): void => {
    if (!options.supported) return;
    const mode = mainWindowCell.get();
    if (mode === 'keep' && !launcherSessionActive && !mainWindowFocusTracked) return;
    mainWindowFocusTracked = true;
    send({ kind: 'main_window_focused', mode });
    if (pendingClose !== undefined) finishLauncherClose();
  };

  const onMainWindowBlur = (): void => {
    if (!options.supported || !mainWindowFocusTracked) return;
    mainWindowFocusTracked = false;
    send({ kind: 'main_window_blurred' });
  };

  const onQuickLauncherOpen = (): void => {
    if (!options.supported) return;
    if (pendingClose !== undefined) finishLauncherClose();
    const mode = quickLauncherCell.get();
    if (mode === 'keep' && !launcherSessionActive) return;
    launcherSessionActive = true;
    send({ kind: 'quick_launcher_opened', mode });
  };

  const onQuickLauncherFocus = (): void => {
    if (!options.supported || !launcherSessionActive) return;
    const mode = quickLauncherCell.get();
    if (mode === 'keep') return;
    send({ kind: 'quick_launcher_focused', mode });
  };

  const onQuickLauncherClose = (): void => {
    if (!options.supported || !launcherSessionActive) return;
    launcherSessionActive = false;
    // AppKit can dismiss the panel just before delivering the main window's key event.
    if (!mainWindowFocusTracked && mainWindowCell.get() !== 'keep') {
      pendingClose = setTimeout(finishLauncherClose, 16);
    } else {
      finishLauncherClose();
    }
  };

  return {
    supported: options.supported,
    mainWindow: () => mainWindowCell.get(),
    quickLauncher: () => quickLauncherCell.get(),
    initialize,
    setMainWindow,
    setQuickLauncher,
    syncQuickLauncherFromExternal,
    onMainWindowFocus,
    onMainWindowBlur,
    onQuickLauncherOpen,
    onQuickLauncherFocus,
    onQuickLauncherClose,
  };
}
