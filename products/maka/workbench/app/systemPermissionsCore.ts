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

export interface PermissionTarget {
  readonly os: string;
  readonly idiom: string;
}

export const hasSystemPermissionsPage = (target: PermissionTarget) =>
  target.os === 'macos' && target.idiom !== 'terminal';

export const offersSystemPermissions = (
  row: { readonly kind: string; readonly permissionDenied?: boolean },
  target: PermissionTarget,
  canOpen: boolean,
) =>
  row.kind === 'failed' &&
  row.permissionDenied === true &&
  canOpen &&
  hasSystemPermissionsPage(target);

/** Settings live in the main window, so the launcher window has to give way first. */
export async function revealFromLauncher(
  launcher: { opened(): boolean; close(): Promise<boolean> },
  reveal: () => void,
): Promise<void> {
  if (launcher.opened() && !(await launcher.close())) return;
  reveal();
}

export const AUTO_COPY_APP_PATH_STORAGE_KEY = 'maka.permissions.autoCopyAppPath';

export type PermissionSubject = 'desktop' | 'host';

const MACOS_APP_BUNDLE_PATH = /^\/(?:[^/\u0000-\u001f\u007f]+\/)*[^/\u0000-\u001f\u007f]+\.app$/i;

export function permissionBundlePath(
  subject: PermissionSubject,
  desktop: { readonly supported: boolean; readonly bundlePath?: string | null } | null | undefined,
  host:
    | {
        readonly local: boolean;
        readonly status?: {
          readonly supported?: boolean;
          readonly bundlePath?: string | null;
        } | null;
      }
    | null
    | undefined,
): string | null {
  const raw =
    subject === 'desktop'
      ? desktop?.supported
        ? desktop.bundlePath
        : null
      : host?.local && host.status?.supported === true
        ? host.status.bundlePath
        : null;
  if (typeof raw !== 'string' || raw !== raw.trim()) return null;
  return MACOS_APP_BUNDLE_PATH.test(raw) ? raw : null;
}

export function parseAutoCopyAppPathPreference(raw: string | null | undefined): boolean {
  return raw === 'true';
}

export interface AutoCopyAppPathStorage {
  getItem(key: string): Promise<string | null>;
  setItem(key: string, value: string): Promise<void>;
}

export interface AutoCopyAppPathStore {
  hydrate(): Promise<boolean>;
  setEnabled(next: boolean): Promise<boolean>;
  dispose(): void;
}

export function createAutoCopyAppPathStore(options: {
  storage: AutoCopyAppPathStorage;
  onChange(enabled: boolean): void;
  onError?(reason: unknown): void;
  key?: string;
}): AutoCopyAppPathStore {
  const key = options.key ?? AUTO_COPY_APP_PATH_STORAGE_KEY;
  let version = 0;
  let current = false;
  let disposed = false;
  let pendingWrite: Promise<void> = Promise.resolve();

  return {
    async hydrate(): Promise<boolean> {
      const token = version;
      try {
        const enabled = parseAutoCopyAppPathPreference(await options.storage.getItem(key));
        if (disposed || token !== version) return current;
        current = enabled;
        options.onChange(enabled);
        return current;
      } catch (reason) {
        if (!disposed && token === version) {
          current = false;
          options.onChange(false);
          options.onError?.(reason);
        }
        return current;
      }
    },
    setEnabled(next: boolean): Promise<boolean> {
      if (disposed) return Promise.resolve(false);
      version++;
      current = next;
      options.onChange(next);
      const serialized = next ? 'true' : 'false';
      const run = pendingWrite.then(
        () => options.storage.setItem(key, serialized),
        () => options.storage.setItem(key, serialized),
      );
      pendingWrite = run.then(
        () => {},
        () => {},
      );
      return run.then(
        () => true,
        (reason) => {
          if (!disposed) options.onError?.(reason);
          return false;
        },
      );
    },
    dispose(): void {
      disposed = true;
      version++;
    },
  };
}

export interface PathCopyController<K> {
  copy(key: K, path: string | null | undefined): Promise<boolean>;
  clear(): void;
  dispose(): void;
}

export function createPathCopyController<K>(options: {
  writeText(text: string): Promise<void>;
  onCopiedChange(key: K | null): void;
  onError(reason: unknown): void;
  resetDelayMs?: number;
  setTimer?: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimer?: (timer: ReturnType<typeof setTimeout>) => void;
}): PathCopyController<K> {
  const resetDelayMs = options.resetDelayMs ?? 1500;
  const setTimer = options.setTimer ?? setTimeout;
  const clearTimer = options.clearTimer ?? clearTimeout;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let generation = 0;
  let disposed = false;

  const stopTimer = () => {
    if (timer !== null) {
      clearTimer(timer);
      timer = null;
    }
  };

  return {
    async copy(key: K, path: string | null | undefined): Promise<boolean> {
      if (disposed || typeof path !== 'string' || path.trim().length === 0) return false;
      const token = ++generation;
      try {
        await options.writeText(path);
        if (disposed || token !== generation) return false;
        stopTimer();
        options.onCopiedChange(key);
        timer = setTimer(() => {
          timer = null;
          if (!disposed && token === generation) options.onCopiedChange(null);
        }, resetDelayMs);
        return true;
      } catch (reason) {
        if (!disposed && token === generation) {
          stopTimer();
          options.onCopiedChange(null);
          options.onError(reason);
        }
        return false;
      }
    },
    clear(): void {
      generation++;
      stopTimer();
      if (!disposed) options.onCopiedChange(null);
    },
    dispose(): void {
      disposed = true;
      generation++;
      stopTimer();
    },
  };
}

export function maybeAutoCopyAppPath<K extends PermissionSubject>(options: {
  enabled: boolean;
  subject: K;
  path: string | null | undefined;
  copyPath: Pick<PathCopyController<K>, 'copy'>;
}): Promise<boolean> | null {
  if (!options.enabled || typeof options.path !== 'string' || options.path.trim().length === 0) {
    return null;
  }
  return options.copyPath.copy(options.subject, options.path);
}
