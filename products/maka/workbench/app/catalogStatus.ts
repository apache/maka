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

import type { AgentSession } from '../../../../packages/plugin-sdk/src/index.js';

type CatalogRowFields = Partial<
  Pick<
    AgentSession,
    | 'revision'
    | 'title'
    | 'updatedAt'
    | 'pinned'
    | 'archived'
    | 'groupId'
    | 'parentTitle'
    | 'homeRoomTitle'
    | 'homeRoomSessionId'
    | 'bakaChat'
    | 'activity'
    | 'hasActiveChildren'
    | 'roomAgents'
    | 'hasUnread'
    | 'unreadCount'
    | 'muted'
    | 'tailMessageId'
    | 'lastReadMessageId'
    | 'lastRunTerminal'
  >
> & { id: string };

export type OptimisticMarkRead = {
  revision: number;
  tailMessageId: string | null;
};

export type ReadFreshnessRow = {
  revision?: number;
  updatedAt?: number;
  hasUnread?: boolean;
  tailMessageId?: string | null;
  lastReadMessageId?: string | null;
};

export type AuthoritativeSessionOptions = {
  /** Local `tailMessageId` when `markRead` was dispatched, if known. */
  expectedTailMessageId?: string | null;
};

export function findKnownSession<T extends { id: string }>(
  sessionId: string,
  sources: readonly (readonly T[] | null | undefined)[],
): T | undefined {
  for (const source of sources) {
    if (!source) continue;
    const found = source.find((session) => session.id === sessionId);
    if (found) return found;
  }
  return undefined;
}

/**
 * Returns true when `candidate` is a stale unread snapshot relative to an already-read `current`
 * row: either a strictly older `revision`, a strictly older `updatedAt` at the same `revision`,
 * or the same `revision` where `current` has already acknowledged the exact same
 * `tailMessageId` (`lastReadMessageId === tailMessageId`) while `candidate` still reports that
 * tail as unread.
 */
export function isStaleUnreadSnapshot(
  candidate: ReadFreshnessRow,
  current: ReadFreshnessRow,
): boolean {
  if (!candidate.hasUnread || current.hasUnread) return false;
  if (candidate.revision !== undefined && current.revision !== undefined) {
    if (candidate.revision < current.revision) return true;
    if (candidate.revision > current.revision) return false;
  }
  if (
    candidate.updatedAt !== undefined &&
    current.updatedAt !== undefined &&
    candidate.updatedAt < current.updatedAt
  ) {
    return true;
  }
  return (
    current.tailMessageId != null &&
    current.lastReadMessageId === current.tailMessageId &&
    candidate.tailMessageId === current.tailMessageId &&
    candidate.lastReadMessageId !== current.lastReadMessageId
  );
}

/**
 * Returns true when an authoritative session writeback (such as a `markRead` reply) may replace
 * `existing` without regressing `revision` or overwriting a concurrent newer unread message.
 * When manual `markRead` settles a newer server tail while `existing` is still at the baseline
 * `expectedTailMessageId` (or has a strictly older `updatedAt`), the reply is accepted.
 */
export function shouldApplyAuthoritativeSession(
  existing: ReadFreshnessRow,
  incoming: ReadFreshnessRow,
  options?: AuthoritativeSessionOptions,
): boolean {
  if (
    existing.revision !== undefined &&
    incoming.revision !== undefined &&
    incoming.revision < existing.revision
  ) {
    return false;
  }
  if (
    existing.revision === incoming.revision &&
    existing.hasUnread &&
    !incoming.hasUnread &&
    existing.tailMessageId != null &&
    existing.tailMessageId !== incoming.tailMessageId
  ) {
    if (
      existing.updatedAt !== undefined &&
      incoming.updatedAt !== undefined &&
      incoming.updatedAt < existing.updatedAt
    ) {
      return false;
    }
    if (
      options?.expectedTailMessageId != null &&
      existing.tailMessageId === options.expectedTailMessageId
    ) {
      return true;
    }
    if (
      existing.updatedAt !== undefined &&
      incoming.updatedAt !== undefined &&
      incoming.updatedAt > existing.updatedAt
    ) {
      return true;
    }
    return false;
  }
  return true;
}

export function resolveAuthoritativeCatalogRow<T extends CatalogRowFields>(
  incoming: T,
  authoritative: T | undefined,
): { row: T; superseded: boolean } {
  if (authoritative === undefined) {
    return { row: incoming, superseded: false };
  }
  if (
    authoritative.revision !== undefined &&
    incoming.revision !== undefined &&
    incoming.revision < authoritative.revision
  ) {
    return { row: authoritative, superseded: false };
  }
  if (isStaleUnreadSnapshot(incoming, authoritative)) {
    return { row: authoritative, superseded: false };
  }
  return { row: incoming, superseded: true };
}

export function applyOptimisticMarkRead<T extends CatalogRowFields>(
  row: T,
  optimistic: OptimisticMarkRead | undefined,
): T {
  if (
    optimistic === undefined ||
    !row.hasUnread ||
    row.revision !== optimistic.revision ||
    (optimistic.tailMessageId !== null && row.tailMessageId !== optimistic.tailMessageId)
  ) {
    return row;
  }
  return {
    ...row,
    hasUnread: false,
    ...(row.unreadCount !== undefined ? { unreadCount: 0 } : {}),
  };
}

export function catalogRowChanged<T extends CatalogRowFields>(prev: T, next: T): boolean {
  return (
    prev.revision !== next.revision ||
    prev.title !== next.title ||
    prev.updatedAt !== next.updatedAt ||
    prev.pinned !== next.pinned ||
    prev.archived !== next.archived ||
    prev.groupId !== next.groupId ||
    prev.parentTitle !== next.parentTitle ||
    prev.homeRoomTitle !== next.homeRoomTitle ||
    prev.homeRoomSessionId !== next.homeRoomSessionId ||
    prev.bakaChat !== next.bakaChat ||
    prev.activity !== next.activity ||
    prev.hasActiveChildren !== next.hasActiveChildren ||
    prev.roomAgents !== next.roomAgents ||
    prev.hasUnread !== next.hasUnread ||
    prev.unreadCount !== next.unreadCount ||
    prev.muted !== next.muted ||
    prev.tailMessageId !== next.tailMessageId ||
    prev.lastReadMessageId !== next.lastReadMessageId ||
    prev.lastRunTerminal !== next.lastRunTerminal
  );
}

export function updateMountedCatalogStatus<T extends CatalogRowFields>(
  mounted: Map<string, T>,
  incoming: readonly T[],
): boolean {
  let changed = false;
  for (const next of incoming) {
    const row = mounted.get(next.id);
    if (row && catalogRowChanged(row, next)) {
      mounted.set(next.id, next);
      changed = true;
    }
  }
  return changed;
}

/**
 * Merges the authoritative head page into a mounted catalog Map in place so
 * newly created sessions, renames, ordering, and run activity appear without
 * waiting for multi-page continuations. Rows dropped from the head window
 * (deleted, archived, unpinned, or filtered out) before the last stable anchor
 * are removed rather than pushed into the tail.
 */
export function mergeMountedCatalogHead<T extends CatalogRowFields>(
  mounted: Map<string, T>,
  incoming: readonly T[],
  previousHeadCount = incoming.length,
): boolean {
  if (incoming.length === 0) return false;

  const mountedIndex = new Map<string, number>();
  const maxPruneIndex = Math.max(0, previousHeadCount) - 1;
  let lastHeadRow: T | undefined;
  let index = 0;
  for (const [id, row] of mounted) {
    mountedIndex.set(id, index);
    if (index === maxPruneIndex) lastHeadRow = row;
    index += 1;
  }

  // Allow stable tail rows shifted upward by head deletions to supply anchor
  // evidence (clamped to previousHeadCount - 1), while rejecting tail rows whose
  // in-place refreshed order already precedes the previous head's last row.
  let cutoff = -1;
  for (let i = incoming.length - 1; i >= 0; i -= 1) {
    const next = incoming[i]!;
    const prevIndex = mountedIndex.get(next.id);
    if (prevIndex === undefined) continue;
    const prev = mounted.get(next.id);
    if (!prev || prev.pinned !== next.pinned || prev.updatedAt !== next.updatedAt) continue;
    if (
      prevIndex > maxPruneIndex &&
      lastHeadRow &&
      ((Boolean(prev.pinned) && !Boolean(lastHeadRow.pinned)) ||
        (Boolean(prev.pinned) === Boolean(lastHeadRow.pinned) &&
          prev.updatedAt !== undefined &&
          lastHeadRow.updatedAt !== undefined &&
          prev.updatedAt > lastHeadRow.updatedAt))
    ) {
      continue;
    }
    cutoff = Math.min(prevIndex, maxPruneIndex);
    break;
  }

  const incomingIds = new Set(incoming.map((session) => session.id));
  const lastIncoming = incoming[incoming.length - 1]!;
  const nextEntries: [string, T][] = incoming.map((session) => [session.id, session]);
  let oldIdx = 0;
  for (const entry of mounted) {
    const [id, row] = entry;
    if (
      oldIdx > cutoff &&
      !incomingIds.has(id) &&
      !(Boolean(row.pinned) && !Boolean(lastIncoming.pinned))
    ) {
      nextEntries.push(entry);
    }
    oldIdx += 1;
  }

  let changed = nextEntries.length !== mounted.size;
  if (!changed) {
    let i = 0;
    for (const [id, row] of mounted) {
      const [nextId, nextRow] = nextEntries[i]!;
      if (id !== nextId || catalogRowChanged(row, nextRow)) {
        changed = true;
        break;
      }
      i += 1;
    }
  }
  if (!changed) return false;

  mounted.clear();
  for (const [id, row] of nextEntries) mounted.set(id, row);
  return true;
}

/** A computer on an earlier version rejects `excludeScheduled`. */
export const rejectsExcludeScheduled = (reason: unknown): boolean =>
  /excludeScheduled|agent_input_invalid/.test(String(reason));
