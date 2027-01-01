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

import type { ServiceMethods, WorkspacePath } from '../../../../packages/plugin-sdk/src/index.js';
import { pathBasename } from './pathUtils.ts';

export type PreviewFileReadPath = NonNullable<
  ServiceMethods['agent']['listDirectory']['input']['path']
>;
export type PreviewDirectoryPage = ServiceMethods['agent']['listDirectory']['output'];
export type PreviewDirectoryEntry = PreviewDirectoryPage['entries'][number];
export type PreviewDirectoryCursor = NonNullable<PreviewDirectoryPage['next']>;

export const MAX_DIRECTORY_PREVIEW_DEPTH = 32;
export const MAX_WATCH_RECONNECTS = 5;
export const STABLE_WATCH_MS = 10_000;
export const MAX_WATCH_BACKOFF_MS = 4_000;

export type PreviewTreeItem = {
  id: string;
  label: string;
  expandable?: boolean;
  disabled?: boolean;
  children?: PreviewTreeItem[];
};

export type DirectorySnapshot = {
  directoryIdentity: string | null;
  entries: readonly PreviewDirectoryEntry[];
  loading: boolean;
  error: string;
  next: PreviewDirectoryCursor | null;
  hasOmittedEntries: boolean;
};

export type DirectoryTreeLabels = {
  loading: string;
  empty: string;
  omitted: string;
  link: string;
  unsupported: string;
  appBundle: string;
  cycle: string;
  depthLimit: string;
};

const CONTROL_AND_BIDI = /[\u0000-\u001F\u007F\u202A-\u202E\u2066-\u2069]/g;

export function sanitizeDisplayName(name: string): string {
  return name.replace(CONTROL_AND_BIDI, ' ');
}

export function isPreviewWorkspacePath(path: PreviewFileReadPath): path is WorkspacePath {
  return 'bytesBase64' in path;
}

export function previewPathKey(path: PreviewFileReadPath): string {
  return isPreviewWorkspacePath(path) ? 'ws:' + path.bytesBase64 : 'ext:' + path.absolute;
}

export function cursorToken(cursor: PreviewDirectoryCursor): string {
  const dirFlag = cursor.isDirectory ? 'd' : 'f';
  return cursor.kind === 'workspace'
    ? 'ws:' + cursor.directoryIdentity + ':' + dirFlag + ':' + cursor.after.bytesBase64
    : 'ext:' + cursor.directoryIdentity + ':' + dirFlag + ':' + cursor.after;
}

export function sameDirectoryCursor(
  left: PreviewDirectoryCursor | null,
  right: PreviewDirectoryCursor | null,
): boolean {
  if (left === null || right === null) return left === right;
  return cursorToken(left) === cursorToken(right);
}

export function compareDirectoryEntries(
  a: Pick<PreviewDirectoryEntry, 'kind' | 'name'>,
  b: Pick<PreviewDirectoryEntry, 'kind' | 'name'>,
): number {
  const dirDiff = Number(b.kind === 'directory') - Number(a.kind === 'directory');
  if (dirDiff !== 0) return dirDiff;
  const al = a.name.toLowerCase();
  const bl = b.name.toLowerCase();
  if (al !== bl) return al < bl ? -1 : 1;
  if (a.name !== b.name) return a.name < b.name ? -1 : 1;
  return 0;
}

export function previewExternalBasename(absolute: string): string {
  return pathBasename(absolute);
}

export function buildChildFileTarget(input: {
  sessionId: string;
  entry: PreviewDirectoryEntry;
  parentPathOf(path: WorkspacePath): WorkspacePath | null;
  pathLabel(path: WorkspacePath): string;
}) {
  const { sessionId, entry, parentPathOf, pathLabel } = input;
  if (isPreviewWorkspacePath(entry.path)) {
    return {
      sessionId,
      path: entry.path,
      parent: parentPathOf(entry.path),
      title: pathLabel(entry.path),
    };
  }
  return {
    sessionId,
    path: entry.path,
    parent: null,
    title: previewExternalBasename(entry.path.absolute),
  };
}

export function buildDirectoryPreviewTree(input: {
  rootKey: string;
  snapshots: ReadonlyMap<string, DirectorySnapshot>;
  expanded: ReadonlySet<string>;
  labels: DirectoryTreeLabels;
  isAppBundle?: (entry: PreviewDirectoryEntry) => boolean;
  maxDepth?: number;
}) {
  const {
    rootKey,
    snapshots,
    expanded,
    labels,
    isAppBundle = () => false,
    maxDepth = MAX_DIRECTORY_PREVIEW_DEPTH,
  } = input;
  const files = new Map<string, PreviewDirectoryEntry>();
  const notes = new Map<string, string>();
  const moreTargets = new Map<string, string>();
  const emittedIds = new Set<string>();
  let childError = '';

  function uniqueId(base: string): string {
    if (!emittedIds.has(base)) {
      emittedIds.add(base);
      return base;
    }
    let suffix = 1;
    while (emittedIds.has(base + '#' + suffix)) suffix += 1;
    const next = base + '#' + suffix;
    emittedIds.add(next);
    return next;
  }

  function content(
    dirKey: string,
    isRoot: boolean,
    depth: number,
    ancestorKeys: ReadonlySet<string>,
    ancestorIdentities: ReadonlySet<string>,
  ): PreviewTreeItem[] {
    const snap = snapshots.get(dirKey);
    if (!snap) return [];
    if (!isRoot && snap.error && !childError) childError = snap.error;

    const nextAncestorKeys = new Set(ancestorKeys);
    nextAncestorKeys.add(dirKey);
    const nextAncestorIds = new Set(ancestorIdentities);
    if (snap.directoryIdentity) nextAncestorIds.add(snap.directoryIdentity);

    const rows: PreviewTreeItem[] = [];
    // Preserve backend-ordered entries without re-sorting across incremental pages.
    for (const entry of snap.entries) {
      const key = previewPathKey(entry.path);
      if (emittedIds.has(key)) continue;
      emittedIds.add(key);
      const label = sanitizeDisplayName(entry.name);

      if (entry.kind === 'directory') {
        if (isAppBundle(entry)) {
          files.set(key, entry);
          notes.set(key, labels.appBundle);
          rows.push({ id: key, label });
          continue;
        }
        let children: PreviewTreeItem[] = [];
        if (expanded.has(key)) {
          const childSnap = snapshots.get(key);
          const childIdentity = childSnap?.directoryIdentity ?? null;
          if (
            nextAncestorKeys.has(key) ||
            (childIdentity !== null && nextAncestorIds.has(childIdentity))
          ) {
            children = [
              { id: uniqueId('status:cycle:' + key), label: labels.cycle, disabled: true },
            ];
          } else if (depth + 1 >= maxDepth) {
            children = [
              { id: uniqueId('status:depth:' + key), label: labels.depthLimit, disabled: true },
            ];
          } else {
            children = content(key, false, depth + 1, nextAncestorKeys, nextAncestorIds);
          }
        }
        rows.push({ id: key, label, expandable: true, children });
        continue;
      }

      if (entry.kind === 'file') {
        files.set(key, entry);
        rows.push({ id: key, label });
        continue;
      }

      notes.set(key, entry.kind === 'symlink' ? labels.link : labels.unsupported);
      rows.push({ id: key, label, disabled: true });
    }

    if (snap.next && !snap.error) {
      const sentinel = uniqueId('more:' + dirKey + '::' + cursorToken(snap.next));
      moreTargets.set(sentinel, dirKey);
      rows.push({ id: sentinel, label: labels.loading, disabled: true });
    }

    if (!isRoot && rows.length === 0) {
      if (snap.error) {
        rows.push({
          id: uniqueId('status:error:' + dirKey),
          label: snap.error,
          disabled: true,
        });
      } else if (snap.loading) {
        rows.push({
          id: uniqueId('status:loading:' + dirKey),
          label: labels.loading,
          disabled: true,
        });
      } else if (snap.hasOmittedEntries) {
        rows.push({
          id: uniqueId('status:omitted:' + dirKey),
          label: labels.omitted,
          disabled: true,
        });
      } else {
        rows.push({
          id: uniqueId('status:empty:' + dirKey),
          label: labels.empty,
          disabled: true,
        });
      }
    }

    return rows;
  }

  const rootSnap = snapshots.get(rootKey);
  const initialIds = new Set<string>();
  if (rootSnap?.directoryIdentity) initialIds.add(rootSnap.directoryIdentity);
  return {
    items: content(rootKey, true, 0, new Set([rootKey]), initialIds),
    files,
    notes,
    moreTargets,
    childError,
  };
}

export const RECOVERABLE_DIRECTORY_ERRORS = new Set([
  'agent_files_not_directory',
  'agent_files_not_found',
  'agent_files_changed',
]);

export function createDirectoryRecoveryState() {
  let lastRecoveredCode: string | null = null;
  return {
    onRootState(code: string | null, loading: boolean): 'recover' | 'none' {
      if (code === null) {
        if (!loading) lastRecoveredCode = null;
        return 'none';
      }
      if (!RECOVERABLE_DIRECTORY_ERRORS.has(code)) return 'none';
      if (lastRecoveredCode === code) return 'none';
      lastRecoveredCode = code;
      return 'recover';
    },
    reset() {
      lastRecoveredCode = null;
    },
  };
}

export type WatchStreamEvent =
  | { kind: 'ready'; directoryIdentity: string }
  | { kind: 'changed' }
  | { kind: 'unavailable'; reason?: string };

export type WatchStreamHandle = {
  next(): Promise<WatchStreamEvent | null>;
  close(): Promise<void>;
};

export function watchBackoffDelayMs(attempt: number): number {
  if (attempt <= 1) return 0;
  return Math.min(250 * 2 ** (attempt - 2), MAX_WATCH_BACKOFF_MS);
}

export async function runWatchReconnectLoop(options: {
  isActive(): boolean;
  open(): Promise<WatchStreamHandle>;
  onStream(stream: WatchStreamHandle | null): void;
  onEvent(event: WatchStreamEvent): void;
  isRetryableError(reason: unknown): boolean;
  createEndedError(): Error;
  createUnavailableError(reason?: string): Error;
  now?: () => number;
  sleep?: (ms: number) => Promise<void>;
  maxReconnects?: number;
  stableMs?: number;
}): Promise<void> {
  const now = options.now ?? (() => Date.now());
  const sleep =
    options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const maxReconnects = options.maxReconnects ?? MAX_WATCH_RECONNECTS;
  const stableMs = options.stableMs ?? STABLE_WATCH_MS;

  for (let reconnects = 0; options.isActive(); ) {
    let opened: WatchStreamHandle | null = null;
    let readyAt: number | null = null;
    try {
      opened = await options.open();
      if (!options.isActive()) {
        await opened.close().catch(() => {});
        return;
      }
      options.onStream(opened);
      for (;;) {
        const change = await opened.next();
        if (!options.isActive()) return;
        if (change === null) {
          if (readyAt !== null && now() - readyAt >= stableMs) {
            reconnects = 0;
          }
          if (reconnects < maxReconnects) {
            reconnects += 1;
            const delay = watchBackoffDelayMs(reconnects);
            if (delay > 0) {
              await sleep(delay);
              if (!options.isActive()) return;
            }
            break;
          }
          throw options.createEndedError();
        }
        if (change.kind === 'unavailable') {
          throw options.createUnavailableError(change.reason);
        }
        if (change.kind === 'ready') {
          readyAt = now();
        } else if (readyAt !== null && now() - readyAt >= stableMs) {
          reconnects = 0;
        }
        options.onEvent(change);
      }
    } catch (reason) {
      if (!options.isActive()) return;
      if (readyAt !== null && now() - readyAt >= stableMs) {
        reconnects = 0;
      }
      if (options.isRetryableError(reason) && reconnects < maxReconnects) {
        reconnects += 1;
        const delay = watchBackoffDelayMs(reconnects);
        if (delay > 0) {
          await sleep(delay);
          if (!options.isActive()) return;
        }
        continue;
      }
      throw reason;
    } finally {
      if (opened) {
        options.onStream(null);
        await opened.close().catch(() => {});
      }
    }
  }
}

type DriverRead<TCursor, TPage> = {
  stream: WatchStreamHandle | null;
  retryTimer: ReturnType<typeof setTimeout> | null;
  retryResolve: (() => void) | null;
  identity: string | null;
  generation: number;
  reading: boolean;
  dirty: boolean;
  extend: boolean;
  watching: boolean;
  page: TPage | null;
  lastCursor: TCursor | null;
};

function clearRetry<TCursor, TPage>(read: DriverRead<TCursor, TPage>) {
  if (read.retryTimer !== null) {
    clearTimeout(read.retryTimer);
    read.retryTimer = null;
  }
  const resolve = read.retryResolve;
  read.retryResolve = null;
  resolve?.();
}

export type PagedDirectorySnapshot<TEntry, TCursor> = {
  entries: TEntry[];
  next: TCursor | null;
  identity: string | null;
  hasOmittedEntries: boolean;
};

class StructuredDirectoryError extends Error {
  readonly code: string;
  readonly displayError: Error;
  constructor(code: string, displayError: Error) {
    super(displayError.message);
    this.code = code;
    this.displayError = displayError;
  }
}

export function createPagedDirectoryDriver<TEntry, TCursor, TPage>(options: {
  watchMode: 'required' | 'lazy';
  invalidationMode: 'preserve-extent' | 'reset-first-page';
  listPage(after: TCursor | null): Promise<TPage>;
  openWatch(): Promise<WatchStreamHandle>;
  entryKey(entry: TEntry): string;
  pageIdentity(page: TPage): string;
  pageEntries(page: TPage): readonly TEntry[];
  pageNext(page: TPage): TCursor | null;
  pageHasOmitted?: (page: TPage) => boolean;
  shouldUpgradeWatch?: (page: TPage) => boolean;
  cursorIdentity(cursor: TCursor): string;
  sameCursor(left: TCursor | null, right: TCursor | null): boolean;
  isRetryableError(reason: unknown): boolean;
  createChangedError(): Error;
  createCursorMismatchError(): Error;
  createNoAdvanceError(): Error;
  createEndedError(): Error;
  createUnavailableError(reason?: string): Error;
  onStart(preserveVisible: boolean): void;
  onIdentity?(identity: string | null): void;
  onInvalidate?(): void;
  onLoaded(snapshot: PagedDirectorySnapshot<TEntry, TCursor>): void;
  onLoadingDone(): void;
  onError(reason: unknown, structuredCode: string | null): void;
  now?: () => number;
  sleep?: (ms: number) => Promise<void>;
}) {
  let current: DriverRead<TCursor, TPage> | null = null;
  let loadedEntries: TEntry[] = [];
  let loadedOmitted = false;

  const owns = (read: DriverRead<TCursor, TPage>) => current === read;
  const abortableSleep = (read: DriverRead<TCursor, TPage>, ms: number): Promise<void> => {
    if (options.sleep) return options.sleep(ms);
    return new Promise((resolve) => {
      clearRetry(read);
      read.retryResolve = resolve;
      read.retryTimer = setTimeout(() => {
        read.retryTimer = null;
        read.retryResolve = null;
        resolve();
      }, ms);
    });
  };
  const closeRead = (read: DriverRead<TCursor, TPage> | null) => {
    if (!read) return;
    clearRetry(read);
    const stream = read.stream;
    read.stream = null;
    if (stream) void stream.close().catch(() => {});
  };
  const stop = () => {
    const previous = current;
    current = null;
    closeRead(previous);
  };
  const fail = (read: DriverRead<TCursor, TPage>, reason: unknown) => {
    if (!owns(read)) return;
    stop();
    loadedEntries = [];
    loadedOmitted = false;
    if (reason instanceof StructuredDirectoryError) {
      options.onError(reason.displayError, reason.code);
      return;
    }
    options.onError(reason, null);
  };

  const startWatchLoop = (read: DriverRead<TCursor, TPage>) => {
    if (!owns(read) || read.watching) return;
    read.watching = true;
    void runWatchReconnectLoop({
      isActive: () => owns(read),
      open: options.openWatch,
      onStream: (stream) => {
        read.stream = stream;
      },
      onEvent: (change) => {
        if (change.kind === 'ready') {
          read.identity = change.directoryIdentity;
          options.onIdentity?.(change.directoryIdentity);
        }
        invalidate(read);
      },
      isRetryableError: options.isRetryableError,
      createEndedError: options.createEndedError,
      createUnavailableError: (reason) => {
        const err = options.createUnavailableError(reason);
        if (reason === 'directory_changed') {
          return new StructuredDirectoryError('agent_files_changed', err);
        }
        return err;
      },
      now: options.now,
      sleep: (ms) => abortableSleep(read, ms),
    }).catch((reason) => fail(read, reason));
  };

  const pump = async (read: DriverRead<TCursor, TPage>) => {
    if (
      !owns(read) ||
      read.reading ||
      (options.watchMode === 'required' && read.identity === null)
    ) {
      return;
    }
    read.reading = true;
    try {
      refill: while (owns(read) && (read.dirty || read.extend)) {
        const generation = read.generation;
        const valid = () => owns(read) && read.generation === generation;
        const list = async (after: TCursor | null) => {
          const page = await options.listPage(after);
          if (!valid()) return null;
          const id = options.pageIdentity(page);
          if (read.identity === null) {
            read.identity = id;
          } else if (id !== read.identity) {
            throw new StructuredDirectoryError('agent_files_changed', options.createChangedError());
          }
          const nextCursor = options.pageNext(page);
          if (nextCursor !== null && options.cursorIdentity(nextCursor) !== read.identity) {
            throw options.createCursorMismatchError();
          }
          if (nextCursor !== null && options.sameCursor(nextCursor, after)) {
            throw options.createNoAdvanceError();
          }
          return page;
        };
        try {
          const extent = loadedEntries.length;
          const rows = new Map<string, TEntry>(
            (read.dirty ? [] : loadedEntries).map((entry) => [options.entryKey(entry), entry]),
          );
          let tail = read.page;
          let omitted = read.dirty ? false : loadedOmitted;
          if (read.dirty) {
            if (options.watchMode === 'lazy' && !read.watching) read.identity = null;
            let after: TCursor | null = null;
            do {
              const page = await list(after);
              if (!page) continue refill;
              for (const entry of options.pageEntries(page)) {
                rows.set(options.entryKey(entry), entry);
              }
              omitted = omitted || Boolean(options.pageHasOmitted?.(page));
              tail = page;
              after = options.pageNext(page);
            } while (
              options.invalidationMode === 'preserve-extent' &&
              after !== null &&
              rows.size < extent
            );
          }
          if (read.extend && tail !== null) {
            const after = options.pageNext(tail);
            if (after !== null) {
              const page = await list(after);
              if (!page) continue refill;
              for (const entry of options.pageEntries(page)) {
                rows.set(options.entryKey(entry), entry);
              }
              omitted = omitted || Boolean(options.pageHasOmitted?.(page));
              tail = page;
            }
          }
          if (!valid()) continue;
          read.page = tail;
          read.lastCursor = tail ? options.pageNext(tail) : null;
          read.dirty = false;
          read.extend = false;
          loadedEntries = [...rows.values()];
          loadedOmitted = omitted;
          options.onLoaded({
            entries: loadedEntries,
            next: read.lastCursor,
            identity: read.identity,
            hasOmittedEntries: omitted,
          });
          if (
            options.watchMode === 'lazy' &&
            tail !== null &&
            options.shouldUpgradeWatch?.(tail) &&
            !read.watching
          ) {
            startWatchLoop(read);
          }
        } catch (reason) {
          if (valid()) fail(read, reason);
        }
      }
    } finally {
      read.reading = false;
      if (owns(read)) options.onLoadingDone();
    }
  };

  const invalidate = (read: DriverRead<TCursor, TPage>) => {
    if (!owns(read)) return;
    read.generation += 1;
    read.dirty = true;
    if (options.invalidationMode === 'reset-first-page') read.extend = false;
    options.onInvalidate?.();
    void pump(read);
  };

  const start = (preserveVisible: boolean) => {
    stop();
    const read: DriverRead<TCursor, TPage> = {
      stream: null,
      retryTimer: null,
      retryResolve: null,
      identity: null,
      generation: 0,
      reading: false,
      dirty: options.watchMode === 'lazy',
      extend: false,
      watching: false,
      page: null,
      lastCursor: null,
    };
    current = read;
    if (!(preserveVisible && options.invalidationMode === 'preserve-extent')) {
      loadedEntries = [];
      loadedOmitted = false;
    }
    options.onStart(preserveVisible);
    if (options.watchMode === 'lazy') {
      void pump(read);
      return;
    }
    startWatchLoop(read);
  };

  start(false);

  return {
    refresh: () => start(true),
    close: stop,
    more() {
      const read = current;
      if (read?.lastCursor !== null && read?.lastCursor !== undefined && !read.extend) {
        read.extend = true;
        void pump(read);
      }
    },
  };
}
