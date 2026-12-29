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

export type QueuedDraftWrite<TEdit = unknown, TSaved = unknown> = {
  /** Authoritative revision known to the caller if no prior write is active in this queue. */
  baseRevision: number;
  /** Authoritative persisted text known to the caller for conflict-free cold-mount merging. */
  baseText?: string;
  edit: TEdit;
  save: (revision: number, edit: TEdit) => Promise<TSaved>;
  /** Extract the new revision from a saved result (omit for non-revisioned stores). */
  savedRevision?: (saved: TSaved) => number | undefined;
  /** Extract the persisted text from a saved result for chained background writes. */
  savedText?: (saved: TSaved) => string | undefined;
  onSaved?: (saved: TSaved, edit: TEdit) => void;
  onError?: (reason: unknown, edit: TEdit) => void;
};

type SessionSlot = {
  inFlight: Promise<void> | null;
  revision: number | null;
  baseText: string | undefined;
  pending: QueuedDraftWrite<any, any> | null;
  lastSaved: unknown;
  hasLastSaved: boolean;
  failedEdit: unknown;
  hasFailedEdit: boolean;
  failedBaseRevision: number | null;
  failedBaseText: string | undefined;
  lastError: { reason: unknown } | null;
};

export type LoadedQueuedDraft<TSaved, TEdit = unknown> =
  | { kind: 'saved'; saved: TSaved }
  | {
      kind: 'loaded';
      saved: TSaved;
      failedEdit?: TEdit;
      failedError?: unknown;
      failedBaseRevision?: number;
      failedBaseText?: string;
    };

export type DraftCommitState<TSaved, TEdit = unknown> = {
  hasLastSaved: boolean;
  lastSaved?: TSaved;
  failedEdit?: TEdit;
  failedBaseRevision?: number;
  failedBaseText?: string;
  failedError?: unknown;
};

export type DraftCommitResult<TSaved> =
  | { committed: true; saved: TSaved; revision?: number; savedText?: string }
  | { committed: false };

export type DraftWriteQueue = {
  /** Submit a latest-wins draft write for `sessionId`. Runs serialized in the background. */
  enqueue<TEdit, TSaved>(
    scope: object,
    sessionId: string,
    write: QueuedDraftWrite<TEdit, TSaved>,
  ): Promise<void>;
  /**
   * Execute an explicit one-shot draft operation serialized behind any active writes for
   * `sessionId`. On commit success, clears any retained failed edit and advances queue state.
   * On failure or abort, throws or returns without polluting `failedEdit`.
   */
  commit<TSaved, TEdit = unknown>(
    scope: object,
    sessionId: string,
    run: (state: DraftCommitState<TSaved, TEdit>) => Promise<DraftCommitResult<TSaved>>,
  ): Promise<boolean>;
  /** True while a write is in flight or queued for `sessionId`. */
  hasPending(scope: object, sessionId: string): boolean;
  /** True while an unrecovered write failure is retained for `sessionId`. */
  hasFailed(scope: object, sessionId: string): boolean;
  /** Return the latest retained failed edit for `sessionId`, if any, without consuming it. */
  peekFailedEdit<TEdit = unknown>(scope: object, sessionId: string): TEdit | undefined;
  /**
   * Wait for any in-flight and queued writes for `sessionId` to settle.
   * Rejects if the latest write failed and has not been recovered or cleared.
   */
  drain(scope: object, sessionId: string): Promise<void>;
  /**
   * Wait for all in-flight and queued writes in `scope` to settle.
   * Rejects with the first failure if any session write failed.
   */
  drainAll(scope: object): Promise<void>;
  /**
   * Synchronize a session re-open with any background draft write for `sessionId`.
   * Waits only for this session's pending writes. Returns the authoritative saved draft
   * when the background write just completed, or loads from host while preserving any
   * unsaved failed edit non-destructively until a later save succeeds or `clear` is called.
   */
  load<TSaved, TEdit = unknown>(
    scope: object,
    sessionId: string,
    loadFromHost: () => Promise<TSaved>,
  ): Promise<LoadedQueuedDraft<TSaved, TEdit>>;
  /** Clear any retained failed-edit recovery state for `sessionId`. */
  clear(scope: object, sessionId: string): void;
};

export function createDraftWriteQueue(): DraftWriteQueue {
  const scopes = new WeakMap<object, Map<string, SessionSlot>>();

  const mapFor = (scope: object, create: boolean): Map<string, SessionSlot> | undefined => {
    let map = scopes.get(scope);
    if (!map && create) {
      map = new Map<string, SessionSlot>();
      scopes.set(scope, map);
    }
    return map;
  };

  const slotFor = (scope: object, sessionId: string, create: boolean): SessionSlot | undefined => {
    const map = mapFor(scope, create);
    if (!map) return undefined;
    let slot = map.get(sessionId);
    if (!slot && create) {
      slot = {
        inFlight: null,
        revision: null,
        baseText: undefined,
        pending: null,
        lastSaved: undefined,
        hasLastSaved: false,
        failedEdit: undefined,
        hasFailedEdit: false,
        failedBaseRevision: null,
        failedBaseText: undefined,
        lastError: null,
      };
      map.set(sessionId, slot);
    }
    return slot;
  };

  const pruneIfIdle = (scope: object, sessionId: string, slot: SessionSlot) => {
    if (
      slot.inFlight === null &&
      slot.pending === null &&
      !slot.hasFailedEdit &&
      slot.lastError === null
    ) {
      mapFor(scope, false)?.delete(sessionId);
    }
  };

  const startLoop = (scope: object, sessionId: string, slot: SessionSlot): Promise<void> => {
    if (slot.inFlight) return slot.inFlight;
    const task = (async () => {
      while (slot.pending !== null) {
        const next = slot.pending;
        slot.pending = null;
        slot.lastError = null;
        const revision = slot.revision ?? next.baseRevision;
        const baseText = slot.baseText !== undefined ? slot.baseText : next.baseText;
        try {
          const saved = await next.save(revision, next.edit);
          const nextRev = next.savedRevision?.(saved);
          if (nextRev !== undefined) slot.revision = nextRev;
          const nextText = next.savedText?.(saved);
          if (nextText !== undefined) slot.baseText = nextText;
          slot.lastSaved = saved;
          slot.hasLastSaved = true;
          slot.hasFailedEdit = false;
          slot.failedEdit = undefined;
          slot.failedBaseRevision = null;
          slot.failedBaseText = undefined;
          slot.lastError = null;
          next.onSaved?.(saved, next.edit);
        } catch (reason) {
          // Retain the newest unsaved edit (either a newer queued edit or this failed one)
          // and notify both the failed write and any superseded pending write.
          const queuedDuringSave = slot.pending as QueuedDraftWrite<any, any> | null;
          slot.pending = null;
          slot.failedEdit = queuedDuringSave ? queuedDuringSave.edit : next.edit;
          slot.hasFailedEdit = true;
          slot.failedBaseRevision = revision;
          slot.failedBaseText = baseText;
          slot.lastError = { reason };
          slot.hasLastSaved = false;
          slot.lastSaved = undefined;
          next.onError?.(reason, next.edit);
          if (queuedDuringSave && queuedDuringSave !== next) {
            queuedDuringSave.onError?.(reason, queuedDuringSave.edit);
          }
          break;
        }
      }
    })().finally(() => {
      if (slot.inFlight === task) slot.inFlight = null;
      if (slot.pending !== null) {
        void startLoop(scope, sessionId, slot);
      } else {
        pruneIfIdle(scope, sessionId, slot);
      }
    });
    slot.inFlight = task;
    return task;
  };

  const waitForSettled = async (
    scope: object,
    sessionId: string,
  ): Promise<SessionSlot | undefined> => {
    let slot = slotFor(scope, sessionId, false);
    while (slot && (slot.inFlight !== null || slot.pending !== null)) {
      const task = slot.inFlight ?? startLoop(scope, sessionId, slot);
      await task;
      const latest = slotFor(scope, sessionId, false);
      if (latest && latest !== slot) slot = latest;
    }
    return slot;
  };

  return {
    enqueue(scope, sessionId, write) {
      const slot = slotFor(scope, sessionId, true)!;
      if (slot.inFlight === null) {
        slot.revision = write.baseRevision;
        slot.baseText = write.baseText;
      }
      slot.pending = write;
      return startLoop(scope, sessionId, slot);
    },

    async commit<TSaved, TEdit = unknown>(
      scope: object,
      sessionId: string,
      run: (state: DraftCommitState<TSaved, TEdit>) => Promise<DraftCommitResult<TSaved>>,
    ): Promise<boolean> {
      await waitForSettled(scope, sessionId);
      const slot = slotFor(scope, sessionId, true)!;
      while (slot.inFlight !== null || slot.pending !== null) {
        const task = slot.inFlight ?? startLoop(scope, sessionId, slot);
        await task;
      }
      let committed = false;
      let commitError: unknown;
      let failed = false;
      const task = (async () => {
        try {
          const result = await run({
            hasLastSaved: slot.hasLastSaved,
            lastSaved: slot.hasLastSaved ? (slot.lastSaved as TSaved) : undefined,
            failedEdit: slot.hasFailedEdit ? (slot.failedEdit as TEdit) : undefined,
            failedBaseRevision: slot.failedBaseRevision ?? undefined,
            failedBaseText: slot.failedBaseText,
            failedError: slot.lastError?.reason,
          });
          if (result.committed) {
            committed = true;
            if (result.revision !== undefined) slot.revision = result.revision;
            if (result.savedText !== undefined) slot.baseText = result.savedText;
            slot.lastSaved = result.saved;
            slot.hasLastSaved = true;
            slot.hasFailedEdit = false;
            slot.failedEdit = undefined;
            slot.failedBaseRevision = null;
            slot.failedBaseText = undefined;
            slot.lastError = null;
          }
        } catch (reason) {
          failed = true;
          commitError = reason;
        }
      })().finally(() => {
        if (slot.inFlight === task) slot.inFlight = null;
        if (slot.pending !== null) {
          void startLoop(scope, sessionId, slot);
        } else {
          pruneIfIdle(scope, sessionId, slot);
        }
      });
      slot.inFlight = task;
      await task;
      if (failed) throw commitError;
      return committed;
    },

    hasPending(scope, sessionId) {
      const slot = slotFor(scope, sessionId, false);
      return slot !== undefined && (slot.inFlight !== null || slot.pending !== null);
    },

    hasFailed(scope, sessionId) {
      const slot = slotFor(scope, sessionId, false);
      return slot !== undefined && (slot.hasFailedEdit || slot.lastError !== null);
    },

    peekFailedEdit<TEdit = unknown>(scope: object, sessionId: string): TEdit | undefined {
      const slot = slotFor(scope, sessionId, false);
      return slot?.hasFailedEdit ? (slot.failedEdit as TEdit) : undefined;
    },

    async drain(scope, sessionId) {
      const slot = await waitForSettled(scope, sessionId);
      if (slot?.lastError) {
        throw slot.lastError.reason;
      }
    },

    async drainAll(scope) {
      const map = mapFor(scope, false);
      if (!map || map.size === 0) return;
      const results = await Promise.allSettled(
        Array.from(map.keys(), (sessionId) => this.drain(scope, sessionId)),
      );
      const firstFailure = results.find(
        (result): result is PromiseRejectedResult => result.status === 'rejected',
      );
      if (firstFailure) throw firstFailure.reason;
    },

    async load<TSaved, TEdit = unknown>(
      scope: object,
      sessionId: string,
      loadFromHost: () => Promise<TSaved>,
    ): Promise<LoadedQueuedDraft<TSaved, TEdit>> {
      const slot = await waitForSettled(scope, sessionId);
      if (!slot) {
        return { kind: 'loaded', saved: await loadFromHost() };
      }
      if (slot.hasFailedEdit) {
        const failedEdit = slot.failedEdit as TEdit;
        const failedError = slot.lastError?.reason;
        const failedBaseRevision = slot.failedBaseRevision ?? undefined;
        const failedBaseText = slot.failedBaseText;
        const saved = await loadFromHost();
        return {
          kind: 'loaded',
          saved,
          failedEdit,
          failedError,
          failedBaseRevision,
          failedBaseText,
        };
      }
      if (slot.hasLastSaved) {
        const saved = slot.lastSaved as TSaved;
        slot.hasLastSaved = false;
        slot.lastSaved = undefined;
        pruneIfIdle(scope, sessionId, slot);
        return { kind: 'saved', saved };
      }
      return { kind: 'loaded', saved: await loadFromHost() };
    },

    clear(scope, sessionId) {
      const map = mapFor(scope, false);
      const slot = map?.get(sessionId);
      if (!slot) return;
      slot.hasFailedEdit = false;
      slot.failedEdit = undefined;
      slot.failedBaseRevision = null;
      slot.failedBaseText = undefined;
      slot.lastError = null;
      slot.hasLastSaved = false;
      slot.lastSaved = undefined;
      pruneIfIdle(scope, sessionId, slot);
    },
  };
}

export const draftWriteQueue = createDraftWriteQueue();
