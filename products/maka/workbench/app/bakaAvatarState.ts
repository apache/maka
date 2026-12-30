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

import type { BakaAvatar, BakaVisualState } from './bakaAppearance';
import type { WorkItem } from './bakaWorkbenchCore';
import type { ObservedState } from './bakaTranscriptCore';

/**
 * Five visual states for the sidebar Baka entry avatar, ordered by precedence:
 * failed > waiting-for-you > thinking > has-news > idle.
 */
export type BakaAvatarState = 'idle' | 'thinking' | 'waiting-for-you' | 'has-news' | 'failed';

export function visualState(state: BakaAvatarState): BakaVisualState {
  switch (state) {
    case 'thinking':
      return 'working';
    case 'waiting-for-you':
      return 'waiting';
    case 'failed':
      return 'error';
    case 'has-news':
    case 'idle':
      return 'idle';
  }
}

export function customAvatarImage(
  avatar: Extract<BakaAvatar, { kind: 'custom' }>,
  state: BakaVisualState,
  reducedMotion: boolean,
) {
  const asset = state === 'idle' ? avatar.defaultAsset : avatar[`${state}Asset`];
  return {
    src: asset ?? avatar.defaultAsset,
    showStatus: asset == null,
    play: state !== 'idle' && !reducedMotion,
  };
}

export type BakaSessionSnapshot = {
  readonly archived?: boolean;
  readonly activity: 'idle' | 'working' | 'waiting';
  readonly hasUnread?: boolean;
  readonly hasActiveChildren?: boolean;
  readonly lastRunTerminal?: 'completed' | 'failed' | 'cancelled' | null;
};

export type BakaRemoteRootInput = {
  readonly rootId: string;
  readonly connected: boolean;
};

export type BakaReceiptsInput =
  | ReadonlyMap<string, ObservedState>
  | Iterable<ObservedState>
  | null
  | undefined;

export type BakaRemoteBakaInput = {
  /** Outbox unread flag (the sole source of truth for Baka unread notifications). */
  readonly unread: boolean;
  readonly openChoiceCount: number;
  readonly session?: BakaSessionSnapshot | null;
  /** Live active workers without sticky sidebar-retained snapshots; preferred when provided. */
  readonly activeWorkers?: readonly BakaSessionSnapshot[];
  readonly workers: readonly BakaSessionSnapshot[];
  /** Live transient worker receipt states observed for this root's Baka workers. */
  readonly workerReceipts?: BakaReceiptsInput;
};

export type DeriveBakaAvatarStateInput = {
  /** Local Baka's own session snapshot (independent of sidebar archive filter). */
  readonly localBakaSession?: BakaSessionSnapshot | null;
  /** Live active direct child workers of local Baka (excluding sticky retained snapshots). */
  readonly localWorkers?: readonly BakaSessionSnapshot[];
  /** Live transient worker receipt states observed for the currently mounted Baka host. */
  readonly localReceipts?: BakaReceiptsInput;
  /** Local unresolved choice cards + waiting workers count. */
  readonly localOpenChoiceCount?: number;
  /** Whether local Baka has unread outbox messages (ignoring active-selection exclusion). */
  readonly localBakaUnread?: boolean;
  /** Multi-computer fleet scope; omitted in single-root mode. */
  readonly fleet?: {
    readonly localRootId: string | null;
    /** Currently active/mounted root in the workbench (used when localRootId is null, e.g. Web). */
    readonly activeRootId?: string | null;
    readonly roots: readonly BakaRemoteRootInput[];
    readonly bakaStates: ReadonlyMap<string, BakaRemoteBakaInput>;
    readonly computerFilter: string | null;
    /** Root whose Baka view is currently open, suppressing only the `has-news` state. */
    readonly excludeUnreadRootId?: string | null;
  } | null;
  /** Single-root shortcut: true when the local Baka view is currently open. */
  readonly localBakaSelected?: boolean;
};

function isLiveSession(
  session: BakaSessionSnapshot | null | undefined,
): session is BakaSessionSnapshot {
  return Boolean(session && !session.archived);
}

/**
 * Persistent failure applies only to Baka's own session when its latest run failed
 * and remains unread (cleared automatically when the user opens Baka and marks it read).
 */
function isUnhandledBakaFailure(session: BakaSessionSnapshot | null | undefined): boolean {
  if (!isLiveSession(session)) return false;
  return (
    session.activity === 'idle' &&
    session.lastRunTerminal === 'failed' &&
    Boolean(session.hasUnread)
  );
}

function isSessionWorking(session: BakaSessionSnapshot | null | undefined): boolean {
  if (!isLiveSession(session)) return false;
  return session.activity === 'working' || Boolean(session.hasActiveChildren);
}

function isSessionWaiting(session: BakaSessionSnapshot | null | undefined): boolean {
  if (!isLiveSession(session)) return false;
  return session.activity === 'waiting';
}

function isReceiptsMap(
  receipts: ReadonlyMap<string, ObservedState> | Iterable<ObservedState>,
): receipts is ReadonlyMap<string, ObservedState> {
  return 'get' in receipts && 'values' in receipts && typeof receipts.values === 'function';
}

function iterReceipts(receipts: BakaReceiptsInput): Iterable<ObservedState> | null {
  if (!receipts) return null;
  return isReceiptsMap(receipts) ? receipts.values() : receipts;
}

/**
 * Whether a local SessionSurface needs its own independent active_or_unread root subscription
 * to preserve local Baka's live state across sidebar filter switches (e.g. Archived / Needs you).
 */
export function needsStandaloneBakaSelfCatalog(input: {
  readonly hasAppActiveOrUnread: boolean;
  readonly hasBakaSession: boolean;
  readonly hasFleet: boolean;
  readonly fleetLocalRootId: string | null;
  readonly hostRootId: string;
}): boolean {
  if (input.hasAppActiveOrUnread || !input.hasBakaSession) return false;
  // Desktop/Terminal fleets exclude their own localRootId from rootCatalog, whereas
  // Web fleets have localRootId === null and observe every root via rootCatalog.watchBakaSelf.
  return !input.hasFleet || input.fleetLocalRootId === input.hostRootId;
}

/**
 * Single source of truth for deriving the sidebar Baka avatar state across
 * single-computer and multi-computer (fleet) views.
 *
 * Precedence: failed > waiting-for-you > thinking > has-news > idle.
 */
export function deriveBakaAvatarState(input: DeriveBakaAvatarStateInput): BakaAvatarState {
  let hasFailed = false;
  let hasWaiting = false;
  let hasThinking = false;
  let hasNews = false;

  const inspectReceipts = (receipts: BakaReceiptsInput) => {
    const iterable = iterReceipts(receipts);
    if (!iterable) return;
    for (const receipt of iterable) {
      if (receipt === 'failed') hasFailed = true;
      else if (receipt === 'awaitingAccess' || receipt === 'blocked') hasWaiting = true;
      else if (receipt === 'retrying') hasThinking = true;
    }
  };

  const inspectRoot = (
    bakaSelf: BakaSessionSnapshot | null | undefined,
    activeWorkers: readonly BakaSessionSnapshot[],
    receipts: BakaReceiptsInput,
    openChoiceCount: number,
    outboxUnread: boolean,
    suppressNews: boolean,
  ) => {
    if (isUnhandledBakaFailure(bakaSelf)) hasFailed = true;
    for (const worker of activeWorkers) {
      if (isSessionWaiting(worker)) hasWaiting = true;
      if (isSessionWorking(worker)) hasThinking = true;
    }
    inspectReceipts(receipts);
    if (openChoiceCount > 0 || isSessionWaiting(bakaSelf)) hasWaiting = true;
    if (isSessionWorking(bakaSelf)) hasThinking = true;
    // Baka notifies unread strictly through its outbox (see unread.ts); silent wakeups
    // setting bakaSelf.hasUnread without outboxUnread must not trigger has-news.
    if (!suppressNews && outboxUnread) {
      hasNews = true;
    }
  };

  const fleet = input.fleet ?? null;
  if (!fleet) {
    inspectRoot(
      input.localBakaSession ?? null,
      input.localWorkers ?? [],
      input.localReceipts ?? null,
      Math.max(0, input.localOpenChoiceCount ?? 0),
      Boolean(input.localBakaUnread),
      Boolean(input.localBakaSelected),
    );
  } else {
    const {
      localRootId,
      activeRootId = null,
      roots,
      bakaStates,
      computerFilter,
      excludeUnreadRootId = null,
    } = fleet;
    const includeLocal =
      localRootId !== null && (computerFilter === null || computerFilter === localRootId);

    if (includeLocal) {
      const localRemoteFallback = bakaStates.get(localRootId);
      const localSelf = input.localBakaSession ?? localRemoteFallback?.session ?? null;
      const localWorkers =
        input.localWorkers ??
        localRemoteFallback?.activeWorkers ??
        localRemoteFallback?.workers ??
        [];
      const localOpenChoices =
        input.localOpenChoiceCount ?? localRemoteFallback?.openChoiceCount ?? 0;
      const localUnread =
        input.localBakaUnread !== undefined
          ? input.localBakaUnread
          : Boolean(localRemoteFallback?.unread);
      inspectRoot(
        localSelf,
        localWorkers,
        input.localReceipts ?? localRemoteFallback?.workerReceipts ?? null,
        Math.max(0, localOpenChoices),
        localUnread,
        excludeUnreadRootId === localRootId,
      );
    }

    let consumedMountedReceipts = includeLocal;
    for (const root of roots) {
      if (!root.connected) continue;
      if (localRootId !== null && root.rootId === localRootId) continue;
      if (computerFilter !== null && root.rootId !== computerFilter) continue;
      const state = bakaStates.get(root.rootId);
      const isMountedActiveRoot =
        localRootId === null && activeRootId !== null && root.rootId === activeRootId;
      if (!state) {
        if (isMountedActiveRoot && input.localReceipts) {
          inspectReceipts(input.localReceipts);
          consumedMountedReceipts = true;
        }
        continue;
      }
      inspectRoot(
        state.session ?? null,
        state.activeWorkers ?? state.workers,
        state.workerReceipts ?? null,
        Math.max(0, state.openChoiceCount),
        Boolean(state.unread),
        excludeUnreadRootId === root.rootId,
      );
      if (isMountedActiveRoot && input.localReceipts) {
        inspectReceipts(input.localReceipts);
        consumedMountedReceipts = true;
      }
    }

    // Web single-host fallback: when localRootId is null and no activeRootId was specified,
    // still honor localReceipts if the mounted host is not filtered out.
    if (!consumedMountedReceipts && localRootId === null && input.localReceipts) {
      const activeAllowed =
        activeRootId !== null
          ? (computerFilter === null || computerFilter === activeRootId) &&
            roots.some((root) => root.rootId === activeRootId && root.connected)
          : computerFilter === null && roots.some((root) => root.connected);
      if (activeAllowed) {
        inspectReceipts(input.localReceipts);
      }
    }
  }

  if (hasFailed) return 'failed';
  if (hasWaiting) return 'waiting-for-you';
  if (hasThinking) return 'thinking';
  if (hasNews) return 'has-news';
  return 'idle';
}

export function workbenchAvatar(
  items: readonly Pick<WorkItem, 'bucket'>[],
  self: BakaSessionSnapshot | null | undefined,
  outboxUnread: boolean,
  openChoiceCount = 0,
): BakaAvatarState {
  if (isUnhandledBakaFailure(self)) return 'failed';
  if (
    openChoiceCount > 0 ||
    isSessionWaiting(self) ||
    items.some((item) => item.bucket === 'needs_you')
  )
    return 'waiting-for-you';
  if (
    (isLiveSession(self) && self.activity === 'working') ||
    items.some((item) => item.bucket === 'in_progress')
  )
    return 'thinking';
  return outboxUnread ? 'has-news' : 'idle';
}

export type BakaAvatarStatusKey =
  | 'Baka · Ready'
  | 'Baka · Thinking'
  | 'Baka · Waiting for you'
  | 'Baka · New messages'
  | 'Baka · Failed';

/**
 * Canonical i18n message key for each Baka avatar state (tooltip and aria-label).
 */
export function bakaAvatarStatusKey(state: BakaAvatarState): BakaAvatarStatusKey {
  switch (state) {
    case 'failed':
      return 'Baka · Failed';
    case 'waiting-for-you':
      return 'Baka · Waiting for you';
    case 'thinking':
      return 'Baka · Thinking';
    case 'has-news':
      return 'Baka · New messages';
    case 'idle':
      return 'Baka · Ready';
  }
}
