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

import { batch, signal } from 'nsh';
import {
  createPagedDirectoryDriver,
  isPreviewWorkspacePath,
  previewPathKey,
  sameDirectoryCursor,
  type PreviewDirectoryCursor,
  type PreviewDirectoryEntry,
  type PreviewDirectoryPage,
  type PreviewFileReadPath,
} from './directoryPreviewCore';
import {
  createText,
  errorMessage,
  errorText,
  isObservationCancelled,
  message,
  UiError,
  type UiText,
} from './text';
import type { Host } from './host';
import type {
  AgentFileCursor,
  AgentFileEntry,
  AgentFilePage,
  WorkspacePath,
} from '../../../../packages/plugin-sdk/src/index.js';

const samePath = (left: WorkspacePath | null, right: WorkspacePath | null) =>
  left?.bytesBase64 === right?.bytesBase64;

function directoryErrorText(reason: unknown): UiText {
  const detail = errorMessage(reason);
  if (detail === 'agent_files_permission_denied') {
    return message('Maka does not have permission to read this directory.');
  }
  if (detail === 'agent_files_not_found') {
    return message('This directory no longer exists.');
  }
  return errorText(reason, 'The directory changed or is unavailable. Refresh to reopen it.');
}

export function watchDirectory(host: Host, sessionId: string, path: WorkspacePath | null) {
  const entries = signal<AgentFileEntry[]>([]);
  const loading = signal(false);
  const error = createText();
  const next = signal<AgentFileCursor | null>(null);

  const driver = createPagedDirectoryDriver<AgentFileEntry, AgentFileCursor, AgentFilePage>({
    watchMode: 'required',
    invalidationMode: 'preserve-extent',
    listPage: (after) => host.query('agent', 'listFiles', { sessionId, path, after }),
    openWatch: () => host.subscribe('agent', 'watchFiles', { sessionId, path }),
    entryKey: (entry) => entry.path.bytesBase64,
    pageIdentity: (page) => page.directoryIdentity,
    pageEntries: (page) => page.entries,
    pageNext: (page) => page.next,
    cursorIdentity: (cursor) => cursor.directoryIdentity,
    sameCursor: (left, right) => samePath(left?.after ?? null, right?.after ?? null),
    isRetryableError: isObservationCancelled,
    createChangedError: () => new UiError('The directory changed. Refresh to reopen it.'),
    createCursorMismatchError: () =>
      new UiError('The file cursor belongs to a different directory.'),
    createNoAdvanceError: () => new UiError('File paging did not advance. Refresh to continue.'),
    createEndedError: () => new UiError('File updates ended. Refresh to reconnect.'),
    createUnavailableError: () =>
      new UiError('The directory changed or is unavailable. Refresh to reopen it.'),
    onStart(preserveVisible) {
      batch(() => {
        if (!preserveVisible) {
          entries.set([]);
          next.set(null);
        }
        error.set('');
        loading.set(true);
      });
    },
    onInvalidate() {
      error.set('');
    },
    onLoaded(snapshot) {
      batch(() => {
        entries.set(snapshot.entries);
        next.set(snapshot.next);
        error.set('');
        loading.set(false);
      });
    },
    onLoadingDone() {
      loading.set(false);
    },
    onError(reason) {
      batch(() => {
        entries.set([]);
        next.set(null);
        error.set(directoryErrorText(reason));
        loading.set(false);
      });
    },
  });

  return {
    entries,
    loading,
    error,
    next,
    refresh: driver.refresh,
    close: driver.close,
    more: driver.more,
  };
}

export type PreviewDirectoryReader = ReturnType<typeof readPreviewDirectory>;

export function readPreviewDirectory(host: Host, sessionId: string, path: PreviewFileReadPath) {
  const entries = signal<PreviewDirectoryEntry[]>([]);
  const loading = signal(false);
  const error = createText();
  const errorCode = signal<string | null>(null);
  const next = signal<PreviewDirectoryCursor | null>(null);
  const identity = signal<string | null>(null);
  const hasOmittedEntries = signal(false);
  const workspace = isPreviewWorkspacePath(path);

  const driver = createPagedDirectoryDriver<
    PreviewDirectoryEntry,
    PreviewDirectoryCursor,
    PreviewDirectoryPage
  >({
    watchMode: workspace ? 'required' : 'lazy',
    invalidationMode: 'reset-first-page',
    listPage: (after) => host.query('agent', 'listDirectory', { sessionId, path, after }),
    openWatch: () =>
      host.subscribe('agent', 'watchFiles', { sessionId, path: workspace ? path : null }),
    entryKey: (entry) => previewPathKey(entry.path),
    pageIdentity: (page) => page.directoryIdentity,
    pageEntries: (page) => page.entries,
    pageNext: (page) => page.next,
    pageHasOmitted: (page) => Boolean(page.hasOmittedEntries),
    shouldUpgradeWatch: (page) => Boolean(page.workspaceRoot),
    cursorIdentity: (cursor) => cursor.directoryIdentity,
    sameCursor: sameDirectoryCursor,
    isRetryableError: isObservationCancelled,
    createChangedError: () => new UiError('The directory changed. Refresh to reopen it.'),
    createCursorMismatchError: () =>
      new UiError('The file cursor belongs to a different directory.'),
    createNoAdvanceError: () => new UiError('File paging did not advance. Refresh to continue.'),
    createEndedError: () => new UiError('File updates ended. Refresh to reconnect.'),
    createUnavailableError: () =>
      new UiError('The directory changed or is unavailable. Refresh to reopen it.'),
    onStart(preserveVisible) {
      batch(() => {
        if (!preserveVisible) {
          entries.set([]);
          next.set(null);
          identity.set(null);
          hasOmittedEntries.set(false);
        }
        errorCode.set(null);
        error.set('');
        loading.set(true);
      });
    },
    onIdentity(value) {
      identity.set(value);
    },
    onInvalidate() {
      errorCode.set(null);
      error.set('');
    },
    onLoaded(snapshot) {
      batch(() => {
        entries.set(snapshot.entries);
        next.set(snapshot.next);
        identity.set(snapshot.identity);
        hasOmittedEntries.set(snapshot.hasOmittedEntries);
        errorCode.set(null);
        error.set('');
        loading.set(false);
      });
    },
    onLoadingDone() {
      loading.set(false);
    },
    onError(reason, structuredCode) {
      const code = structuredCode ?? (errorMessage(reason) || null);
      batch(() => {
        entries.set([]);
        next.set(null);
        identity.set(null);
        hasOmittedEntries.set(false);
        errorCode.set(code);
        error.set(directoryErrorText(reason));
        loading.set(false);
      });
    },
  });

  return {
    entries,
    loading,
    next,
    identity,
    hasOmittedEntries,
    error,
    errorCode,
    refresh: driver.refresh,
    close: driver.close,
    more: driver.more,
  };
}
