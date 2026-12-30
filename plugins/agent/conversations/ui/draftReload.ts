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

import type { QuoteRef } from '../../../../packages/plugin-sdk/src/index.js';
import type {
  DraftWriteQueue,
  LoadedQueuedDraft,
} from '../../../../products/maka/workbench/app/draftWriteQueue';
import { draftQuoteLimit, mergeRestoredIntoHeldDraft, restoredDraftQuotes } from './sendReceipt.ts';

export type DraftReloadDecision = 'ignore' | 'advance' | 'apply';

/**
 * Revisions only move forward: a delayed reload must never rewind the local
 * base or overwrite edits typed while the reload was in flight.
 */
export function decideDraftReload(
  currentRevision: number,
  storedRevision: number,
  hasPendingEdit: boolean,
): DraftReloadDecision {
  if (storedRevision <= currentRevision) return 'ignore';
  return hasPendingEdit ? 'advance' : 'apply';
}

/**
 * Ordinary edits hand off to the background queue without blocking leave, while
 * held edits, direct save tasks, and edits buffered behind an active draft reload
 * wait for handoff before the view can be left or evicted.
 */
export function needsConversationLeaveFlush(state: {
  hasHeldDraft: boolean;
  hasDirectSaveTask: boolean;
  hasPendingDraft: boolean;
  draftReloading: boolean;
}): boolean {
  return (
    state.hasHeldDraft || state.hasDirectSaveTask || (state.hasPendingDraft && state.draftReloading)
  );
}

export type DraftEditShape<File extends { id: string }> = {
  text: string;
  attachments: File[];
  settledUploads: string[];
  quotes: QuoteRef[];
};

export type SavedDraftShape<File extends { id: string }> = {
  revision: number;
  text: string;
  attachments: File[];
  quotes?: QuoteRef[];
};

/**
 * Resolves the initial mounted composer state from a queue-synchronized draft load.
 * If Host advanced past the failed edit's base revision while unmounted, merge the
 * newer Host additions into the failed edit without re-appending unchanged base text.
 */
export function resolveMountedDraftLoad<File extends { id: string }>(
  loaded: LoadedQueuedDraft<SavedDraftShape<File>, DraftEditShape<File>>,
): {
  text: string;
  quotes: QuoteRef[];
  attachments: File[];
  pendingDraft: DraftEditShape<File> | null;
  recoveredFailedEdit: boolean;
  failedError: unknown;
} {
  if (loaded.kind === 'loaded' && loaded.failedEdit) {
    if (
      loaded.failedBaseRevision !== undefined &&
      loaded.saved.revision > loaded.failedBaseRevision
    ) {
      const hostTextUnchanged =
        loaded.failedBaseText !== undefined && loaded.saved.text === loaded.failedBaseText;
      const merged = mergeRestoredIntoHeldDraft(
        loaded.failedEdit,
        hostTextUnchanged ? { ...loaded.saved, text: '' } : loaded.saved,
      );
      return {
        text: merged.text,
        quotes: merged.quotes,
        attachments: merged.attachments,
        pendingDraft: merged,
        recoveredFailedEdit: true,
        failedError: loaded.failedError,
      };
    }
    return {
      text: loaded.failedEdit.text,
      quotes: loaded.failedEdit.quotes ?? [],
      attachments: loaded.failedEdit.attachments,
      pendingDraft: null,
      recoveredFailedEdit: true,
      failedError: loaded.failedError,
    };
  }
  return {
    text: loaded.saved.text,
    quotes: loaded.saved.quotes ?? [],
    attachments: loaded.saved.attachments,
    pendingDraft: null,
    recoveredFailedEdit: false,
    failedError: undefined,
  };
}

/**
 * Coordinates forwarding a quote into an unmounted session as an explicit one-shot commit
 * via draftWriteQueue. On success, both any retained failedEdit and the forwarded quote are
 * persisted and the failure state clears; on failure, the error propagates without polluting
 * failedEdit with the uncommitted forwarded quote.
 */
export async function forwardQuoteToUnmountedSession<File extends { id: string }>(options: {
  queue: DraftWriteQueue;
  scope: object;
  sessionId: string;
  quote: QuoteRef;
  loadFromHost: () => Promise<SavedDraftShape<File>>;
  saveToHost: (revision: number, edit: DraftEditShape<File>) => Promise<SavedDraftShape<File>>;
  stillUnmounted?: () => boolean;
}): Promise<'saved' | 'full' | 'oversize' | 'stale'> {
  const { queue, scope, sessionId, quote, loadFromHost, saveToHost, stillUnmounted } = options;
  let outcome: 'saved' | 'full' | 'oversize' | 'stale' = 'saved';
  await queue.commit<SavedDraftShape<File>, DraftEditShape<File>>(
    scope,
    sessionId,
    async (state) => {
      const loaded: LoadedQueuedDraft<
        SavedDraftShape<File>,
        DraftEditShape<File>
      > = state.failedEdit !== undefined
        ? {
            kind: 'loaded',
            saved: await loadFromHost(),
            failedEdit: state.failedEdit,
            failedBaseRevision: state.failedBaseRevision,
            failedBaseText: state.failedBaseText,
            failedError: state.failedError,
          }
        : state.hasLastSaved && state.lastSaved !== undefined
          ? { kind: 'saved', saved: state.lastSaved }
          : { kind: 'loaded', saved: await loadFromHost() };
      if (stillUnmounted && !stillUnmounted()) {
        outcome = 'stale';
        return { committed: false };
      }
      const base = resolveMountedDraftLoad(loaded);
      const quotes = restoredDraftQuotes(base.quotes, [quote]);
      const limit = draftQuoteLimit(quotes);
      if (limit) {
        outcome = limit;
        return { committed: false };
      }
      const nextEdit: DraftEditShape<File> = {
        text: base.text,
        attachments: base.attachments,
        settledUploads:
          loaded.kind === 'loaded' && loaded.failedEdit ? loaded.failedEdit.settledUploads : [],
        quotes,
      };
      const saved = await saveToHost(loaded.saved.revision, nextEdit);
      return {
        committed: true,
        saved,
        revision: saved.revision,
        savedText: saved.text,
      };
    },
  );
  return outcome;
}

/**
 * Flushes any local pending draft, direct save task, or retained queue failure for a
 * session. Returns false on write failure without mutating read-only send-failure state,
 * leaving send-specific failure locking strictly to the frozen-send path.
 */
export async function flushQueuedDraft<TEdit>(options: {
  queue: DraftWriteQueue;
  scope: object;
  sessionId: string;
  awaitReload: () => Promise<void>;
  hasPendingLocal: () => boolean;
  hasDirectSave: () => boolean;
  startLocalSave: () => void;
  awaitDirectSave: () => Promise<void>;
  restorePendingFromFailed: (edit: TEdit) => void;
  isAlive: () => boolean;
  isLocked: () => boolean;
}): Promise<boolean> {
  const {
    queue,
    scope,
    sessionId,
    awaitReload,
    hasPendingLocal,
    hasDirectSave,
    startLocalSave,
    awaitDirectSave,
    restorePendingFromFailed,
    isAlive,
    isLocked,
  } = options;
  await awaitReload();
  if (
    isAlive() &&
    !isLocked() &&
    !hasPendingLocal() &&
    !hasDirectSave() &&
    !queue.hasPending(scope, sessionId) &&
    queue.hasFailed(scope, sessionId)
  ) {
    const retained = queue.peekFailedEdit<TEdit>(scope, sessionId);
    if (retained !== undefined) restorePendingFromFailed(retained);
  }
  while (
    isAlive() &&
    !isLocked() &&
    (hasPendingLocal() ||
      hasDirectSave() ||
      queue.hasPending(scope, sessionId) ||
      queue.hasFailed(scope, sessionId))
  ) {
    startLocalSave();
    if (hasDirectSave()) {
      try {
        await awaitDirectSave();
      } catch {
        return false;
      }
    }
    if (queue.hasPending(scope, sessionId) || queue.hasFailed(scope, sessionId)) {
      try {
        await queue.drain(scope, sessionId);
      } catch {
        return false;
      }
    }
  }
  return isAlive() && !isLocked() && !queue.hasFailed(scope, sessionId);
}

/**
 * Atomically hands ownership of a failed frozen send back to the editable composer
 * before attempting to persist the restored draft. Clearing the frozen card at the
 * same instant editing resumes prevents any half-handoff state where a stale failed
 * card could retry and send a later composer edit.
 */
export async function handoffFrozenSendToComposer(options: {
  releaseToComposer: () => void;
  flush: () => Promise<boolean>;
  isAlive: () => boolean;
  onFlushFailed: () => void;
  onComplete: () => void;
}): Promise<boolean> {
  options.releaseToComposer();
  const flushed = await options.flush();
  if (!options.isAlive()) return false;
  if (!flushed) {
    options.onFlushFailed();
    return false;
  }
  options.onComplete();
  return true;
}
