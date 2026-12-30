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

import { batch, cleanup, computed, effect, signal, untracked } from 'nsh';
import {
  BoundedPlainTextCache,
  buildConversationFindIndex,
  buildUnifiedFindItems,
  currentForPart,
  findLoadedTargetIndex,
  findQueryRanges,
  highlightForPart,
  rangesForPart,
  resolveActiveFindIndex,
  resolveStepAfterLoadMore,
  searchPartKey,
  shouldLoadMoreOnStep,
  stepFindMatchIndex,
  type BindSearchHighlight,
  type ConversationFindIndex,
  type ConversationFindMatch,
  type FindMatchMode,
  type FindTextRange,
  type PreviewSearchHighlighter,
  type RemoteFindMatch,
  type SearchableSegment,
  type UnifiedFindItem,
} from './conversationFindCore';

export interface ConversationFindControllerOptions<TRemote> {
  isAlive(): boolean;
  /** Whether in-conversation find is currently active in the visible reading mode. */
  isSurfaceActive(): boolean;
  /** Collects searchable segments from currently loaded/visible rows. */
  collectSegments(
    query: string,
    mode: FindMatchMode,
    terms: readonly string[] | undefined,
    plainTextCache: BoundedPlainTextCache,
  ): SearchableSegment[];
  /** Optional unloaded-history remote matches discovered by durable backend search. */
  remoteMatches?(): readonly RemoteFindMatch<TRemote>[];
  remoteSearching?(): boolean;
  remoteHasMore?(): boolean;
  remoteFailed?(): boolean;
  /** Returns true when `segmentKey` is rendered by a TextView supporting `revealRange`. */
  isTextViewSegment?(segmentKey: string): boolean;
  /** Scrolls the conversation/room to a loaded match and opens any collapsed wrapper. */
  revealLoaded(match: ConversationFindMatch): void;
  /** Loads an unloaded durable match into view, returning the resolved loaded key/rowId if any. */
  revealRemote?(
    target: TRemote,
    direction: -1 | 1,
    isCurrent: () => boolean,
  ): Promise<{ entryKey?: string; rowId?: string } | null>;
  /** Loads another page of remote matches when stepping past the current range while remoteHasMore() is true. */
  loadMoreRemote?(direction: -1 | 1): Promise<boolean>;
  onOpen?(): void;
  onClose?(restoreFocus: boolean): void;
  onError?(reason: unknown): void;
}

export interface ConversationFindController<TRemote> {
  open: () => boolean;
  active: () => boolean;
  query: () => string;
  mode: () => FindMatchMode;
  terms: () => readonly string[] | undefined;
  focusSeq: () => number;
  count: () => number;
  current: () => number;
  searching: () => boolean;
  hasMore: () => boolean;
  failed: () => boolean;
  activeMatch: () => ConversationFindMatch | null;
  openFind(options?: {
    initialQuery?: string;
    mode?: FindMatchMode;
    terms?: readonly string[];
    preferredEntryKey?: string | null;
    preferredRowId?: string | null;
    focusInput?: boolean;
  }): void;
  setQuery(value: string): void;
  step(delta: -1 | 1): void;
  close(restoreFocus?: boolean): void;
  cancelPending(): void;
  bindOwner(ownerKey: string): BindSearchHighlight;
  highlightPreview: PreviewSearchHighlighter;
  clearCache(): void;
}

export function createConversationFindController<TRemote = never>(
  options: ConversationFindControllerOptions<TRemote>,
): ConversationFindController<TRemote> {
  const findOpen = signal(false);
  const findQuery = signal('');
  const findMode = signal<FindMatchMode>('literal');
  const findTerms = signal<readonly string[] | undefined>(undefined);
  const findFocusSeq = signal(0);
  const preferredSeq = signal(0);
  const findActiveIndex = signal(-1);
  const remoteLoading = signal(false);
  const navigationFailed = signal(false);
  const rejectedRemoteKeys = signal<ReadonlySet<string>>(new Set());

  const rejectRemoteKey = (key: string) => {
    const prev = rejectedRemoteKeys();
    if (prev.has(key)) return;
    const next = new Set(prev);
    next.add(key);
    rejectedRemoteKeys.set(next);
  };

  const clearRejectedRemoteKeys = () => {
    if (rejectedRemoteKeys().size > 0) {
      rejectedRemoteKeys.set(new Set());
    }
  };

  let preferredEntryKey: string | null = null;
  let preferredRowId: string | null = null;
  let preferredRemoteKey: string | null = null;
  let preferLastInPreferred = false;
  let previousMatch: ConversationFindMatch | null = null;
  let remoteRequestSeq = 0;
  let activeLoadMoreSeq: number | null = null;
  let indexRevisionSeq = 0;

  const plainTextCache = new BoundedPlainTextCache(512);
  const textViewRefs = new Map<string, { revealRange(range: FindTextRange): void }>();
  let pendingReveal: { partKey: string; range: FindTextRange } | null = null;

  cleanup(() => {
    remoteRequestSeq += 1;
    activeLoadMoreSeq = null;
    plainTextCache.clear();
    textViewRefs.clear();
    pendingReveal = null;
  });

  const active = () => findOpen() && options.isSurfaceActive();

  const findIndexState = computed<{
    readonly index: ConversationFindIndex;
    readonly revision: number;
  } | null>(() => {
    if (!active()) return null;
    const query = findQuery();
    if (!query.trim()) return null;
    const segments = options.collectSegments(query, findMode(), findTerms(), plainTextCache);
    indexRevisionSeq += 1;
    return { index: buildConversationFindIndex(segments), revision: indexRevisionSeq };
  });

  const findIndex = () => findIndexState()?.index ?? null;

  const unifiedItems = computed<readonly UnifiedFindItem<TRemote>[]>(() => {
    if (!active() || !findQuery().trim()) return [];
    const loaded = findIndex()?.matches ?? [];
    const rejected = rejectedRemoteKeys();
    const rawRemote = options.remoteMatches?.() ?? [];
    const remote =
      rejected.size === 0 ? rawRemote : rawRemote.filter((item) => !rejected.has(item.key));
    return buildUnifiedFindItems(loaded, remote);
  });

  const activeItem = computed<UnifiedFindItem<TRemote> | null>(() => {
    const items = unifiedItems();
    const pos = findActiveIndex();
    return pos >= 0 && pos < items.length ? items[pos]! : null;
  });

  const activeMatch = computed<ConversationFindMatch | null>(() => {
    const item = activeItem();
    return item?.kind === 'loaded' ? item.match : null;
  });

  const isTextViewSegment = (segmentKey: string) =>
    options.isTextViewSegment ? options.isTextViewSegment(segmentKey) : segmentKey !== 'plain';

  const revealLoadedMatch = (match: ConversationFindMatch) => {
    options.revealLoaded(match);
    const partKey = searchPartKey(match.ownerKey, match.segmentKey);
    const view = textViewRefs.get(partKey);
    if (view) {
      pendingReveal = null;
      view.revealRange(match.range);
    } else if (isTextViewSegment(match.segmentKey)) {
      pendingReveal = { partKey, range: match.range };
    } else {
      pendingReveal = null;
    }
  };

  const restoreFailedIndex = (previousIndex: number) => {
    const items = unifiedItems();
    if (previousMatch) {
      findActiveIndex.set(
        resolveActiveFindIndex({
          items,
          previous: previousMatch,
        }),
      );
      return;
    }
    if (previousIndex >= 0 && previousIndex < items.length) {
      findActiveIndex.set(previousIndex);
    } else {
      findActiveIndex.set(
        resolveActiveFindIndex({
          items,
          previous: null,
        }),
      );
    }
  };

  const navigateToRemote = (
    remote: RemoteFindMatch<TRemote>,
    delta: -1 | 1,
    previousIndex: number,
  ) => {
    if (!options.revealRemote) {
      restoreFailedIndex(previousIndex);
      return;
    }
    const req = ++remoteRequestSeq;
    const isCurrent = () =>
      options.isAlive() && options.isSurfaceActive() && req === remoteRequestSeq && findOpen();
    preferredRemoteKey = remote.key;
    preferLastInPreferred = delta < 0;
    navigationFailed.set(false);
    remoteLoading.set(true);
    void options
      .revealRemote(remote.target, delta, isCurrent)
      .then((resolved) => {
        if (!isCurrent()) return;
        preferredRemoteKey = null;
        if (!resolved) {
          preferredEntryKey = null;
          preferredRowId = null;
          preferLastInPreferred = false;
          rejectRemoteKey(remote.key);
          navigationFailed.set(true);
          restoreFailedIndex(previousIndex);
          return;
        }
        const items = unifiedItems();
        const next = findLoadedTargetIndex({
          items,
          preferredEntryKey: resolved.entryKey,
          preferredRowId: resolved.rowId,
          preferLastInPreferred: delta < 0,
        });
        preferredEntryKey = null;
        preferredRowId = null;
        preferLastInPreferred = false;
        const item = next >= 0 ? (items[next] ?? null) : null;
        if (item?.kind !== 'loaded') {
          rejectRemoteKey(remote.key);
          navigationFailed.set(true);
          restoreFailedIndex(previousIndex);
          return;
        }
        findActiveIndex.set(next);
        previousMatch = item.match;
        revealLoadedMatch(item.match);
      })
      .catch((reason) => {
        if (!isCurrent()) return;
        preferredRemoteKey = null;
        preferredEntryKey = null;
        preferredRowId = null;
        preferLastInPreferred = false;
        navigationFailed.set(true);
        restoreFailedIndex(previousIndex);
        options.onError?.(reason);
      })
      .finally(() => {
        if (options.isAlive() && req === remoteRequestSeq) remoteLoading.set(false);
      });
  };

  effect(() => {
    const items = unifiedItems();
    preferredSeq();
    // While an explicit remote page load is in flight, defer active-match resolution
    // to navigateToRemote's completion handler to avoid a double-scroll jump or re-entry.
    if (untracked(remoteLoading)) return;
    if (items.length === 0) {
      untracked(() => {
        previousMatch = null;
        if (findActiveIndex() !== -1) findActiveIndex.set(-1);
      });
      return;
    }
    untracked(() => {
      const hadPreference =
        preferredEntryKey !== null || preferredRowId !== null || preferredRemoteKey !== null;
      const next = resolveActiveFindIndex({
        items,
        previous: previousMatch,
        preferredEntryKey,
        preferredRowId,
        preferredRemoteKey,
        preferLastInPreferred,
      });
      const resolved = next >= 0 ? (items[next] ?? null) : null;
      const resolvedLoaded = resolved?.kind === 'loaded' ? resolved.match : null;
      const changed =
        hadPreference ||
        (resolvedLoaded !== null &&
          (previousMatch === null ||
            resolvedLoaded.entryKey !== previousMatch.entryKey ||
            resolvedLoaded.ownerKey !== previousMatch.ownerKey ||
            resolvedLoaded.segmentKey !== previousMatch.segmentKey ||
            resolvedLoaded.range.start !== previousMatch.range.start));

      if (resolvedLoaded) {
        preferredEntryKey = null;
        preferredRowId = null;
        preferredRemoteKey = null;
        preferLastInPreferred = false;
        previousMatch = resolvedLoaded;
      } else if (resolved?.kind === 'remote') {
        previousMatch = null;
      }
      findActiveIndex.set(next);
      if (resolvedLoaded && changed) {
        revealLoadedMatch(resolvedLoaded);
      }
    });
  });

  const openFind: ConversationFindController<TRemote>['openFind'] = (openOptions) => {
    if (!options.isAlive()) return;
    options.onOpen?.();
    const hasPreferredTarget =
      openOptions?.preferredEntryKey !== undefined || openOptions?.preferredRowId !== undefined;
    if (openOptions?.preferredEntryKey !== undefined) {
      preferredEntryKey = openOptions.preferredEntryKey;
    }
    if (openOptions?.preferredRowId !== undefined) {
      preferredRowId = openOptions.preferredRowId;
    }
    preferLastInPreferred = false;
    if (hasPreferredTarget || openOptions?.initialQuery !== undefined) {
      remoteRequestSeq += 1;
      activeLoadMoreSeq = null;
      preferredRemoteKey = null;
    }
    batch(() => {
      if (hasPreferredTarget || openOptions?.initialQuery !== undefined) {
        remoteLoading.set(false);
      }
      navigationFailed.set(false);
      if (openOptions?.initialQuery !== undefined) {
        clearRejectedRemoteKeys();
        findQuery.set(openOptions.initialQuery);
        findMode.set(openOptions.mode ?? 'literal');
        findTerms.set(openOptions.terms);
        previousMatch = null;
      }
      findOpen.set(true);
      if (hasPreferredTarget) {
        preferredSeq.set(preferredSeq() + 1);
      }
      if (openOptions?.focusInput !== false) {
        findFocusSeq.set(findFocusSeq() + 1);
      }
    });
  };

  const setQuery = (value: string) => {
    remoteRequestSeq += 1;
    activeLoadMoreSeq = null;
    previousMatch = null;
    preferredEntryKey = null;
    preferredRowId = null;
    preferredRemoteKey = null;
    preferLastInPreferred = false;
    batch(() => {
      clearRejectedRemoteKeys();
      remoteLoading.set(false);
      navigationFailed.set(false);
      findMode.set('literal');
      findTerms.set(undefined);
      findQuery.set(value);
    });
  };

  const step = (delta: -1 | 1) => {
    const items = unifiedItems();
    const current = findActiveIndex();
    if (
      options.loadMoreRemote &&
      shouldLoadMoreOnStep(current, items.length, delta, Boolean(options.remoteHasMore?.()))
    ) {
      if (activeLoadMoreSeq !== null) return;
      const previousRemoteKeys = new Set<string>();
      for (const item of items) {
        if (item.kind === 'remote') previousRemoteKeys.add(item.remote.key);
      }
      const req = ++remoteRequestSeq;
      activeLoadMoreSeq = req;
      navigationFailed.set(false);
      remoteLoading.set(true);
      void options
        .loadMoreRemote(delta)
        .then((loadedMore) => {
          if (
            !options.isAlive() ||
            !options.isSurfaceActive() ||
            req !== remoteRequestSeq ||
            !findOpen()
          ) {
            return;
          }
          if (!loadedMore) {
            if (options.remoteFailed?.()) {
              navigationFailed.set(true);
              return;
            }
            if (options.remoteHasMore?.()) {
              return;
            }
          }
          const afterItems = unifiedItems();
          if (afterItems.length === 0) return;
          const fallbackIndex =
            current >= 0 && current < afterItems.length
              ? current
              : resolveActiveFindIndex({
                  items: afterItems,
                  previous: previousMatch,
                });
          const next = resolveStepAfterLoadMore({
            items: afterItems,
            previousRemoteKeys,
            fallbackIndex,
            delta,
          });
          const item = next >= 0 ? (afterItems[next] ?? null) : null;
          findActiveIndex.set(next);
          if (!item) return;
          if (item.kind === 'loaded') {
            previousMatch = item.match;
            revealLoadedMatch(item.match);
          } else {
            navigateToRemote(item.remote, delta, current);
          }
        })
        .catch((reason) => {
          if (
            !options.isAlive() ||
            !options.isSurfaceActive() ||
            req !== remoteRequestSeq ||
            !findOpen()
          ) {
            return;
          }
          navigationFailed.set(true);
          options.onError?.(reason);
        })
        .finally(() => {
          if (activeLoadMoreSeq === req) activeLoadMoreSeq = null;
          if (options.isAlive() && req === remoteRequestSeq) {
            remoteLoading.set(false);
          }
        });
      return;
    }
    if (items.length === 0) return;
    navigationFailed.set(false);
    const next = stepFindMatchIndex(current, items.length, delta);
    const item = items[next] ?? null;
    findActiveIndex.set(next);
    if (!item) return;
    if (item.kind === 'loaded') {
      remoteRequestSeq += 1;
      activeLoadMoreSeq = null;
      remoteLoading.set(false);
      previousMatch = item.match;
      revealLoadedMatch(item.match);
    } else {
      navigateToRemote(item.remote, delta, current);
    }
  };

  const cancelPending = () => {
    remoteRequestSeq += 1;
    activeLoadMoreSeq = null;
    pendingReveal = null;
    preferredRemoteKey = null;
    preferredEntryKey = null;
    preferredRowId = null;
    preferLastInPreferred = false;
    remoteLoading.set(false);
  };

  const close = (restoreFocus = false) => {
    cancelPending();
    plainTextCache.clear();
    previousMatch = null;
    batch(() => {
      clearRejectedRemoteKeys();
      navigationFailed.set(false);
      findOpen.set(false);
      findQuery.set('');
      findMode.set('literal');
      findTerms.set(undefined);
      findActiveIndex.set(-1);
    });
    options.onClose?.(restoreFocus);
  };

  const bindOwner =
    (ownerKey: string): BindSearchHighlight =>
    (segmentKey: string) => {
      const partKey = searchPartKey(ownerKey, segmentKey);
      let currentRef: { revealRange(range: FindTextRange): void } | null = null;
      return {
        ranges: () => rangesForPart(findIndex(), ownerKey, segmentKey),
        current: () => currentForPart(activeMatch(), ownerKey, segmentKey),
        version: () => {
          const state = findIndexState();
          if (!state) return null;
          const ranges = rangesForPart(state.index, ownerKey, segmentKey);
          if (ranges.length === 0) return null;
          return `${partKey}:${state.revision}`;
        },
        highlight: () => highlightForPart(findIndex(), activeMatch(), ownerKey, segmentKey),
        onRef: (ref) => {
          const prev = currentRef;
          currentRef = ref ?? null;
          if (currentRef) {
            textViewRefs.set(partKey, currentRef);
            if (pendingReveal && pendingReveal.partKey === partKey) {
              const target = pendingReveal;
              pendingReveal = null;
              currentRef.revealRange(target.range);
            }
          } else if (prev && textViewRefs.get(partKey) === prev) {
            textViewRefs.delete(partKey);
          }
        },
        dispose: () => {
          if (currentRef && textViewRefs.get(partKey) === currentRef) {
            textViewRefs.delete(partKey);
          }
          currentRef = null;
        },
      };
    };

  const highlightPreview: PreviewSearchHighlighter = (previewText: string, ownerKey?: string) => {
    if (!active() || !previewText) return null;
    const query = findQuery();
    if (!query.trim()) return null;
    const ranges = findQueryRanges(previewText, query, findMode(), findTerms());
    if (ranges.length === 0) return null;
    const activeItemMatch = ownerKey ? activeMatch() : null;
    const current =
      activeItemMatch &&
      activeItemMatch.ownerKey === ownerKey &&
      activeItemMatch.localIndex < ranges.length &&
      activeItemMatch.range.start < previewText.length
        ? activeItemMatch.localIndex
        : null;
    return { ranges, current };
  };

  return {
    open: findOpen,
    active,
    query: findQuery,
    mode: findMode,
    terms: findTerms,
    focusSeq: findFocusSeq,
    count: () => unifiedItems().length,
    current: () => findActiveIndex(),
    searching: () => remoteLoading() || Boolean(options.remoteSearching?.()),
    hasMore: () => Boolean(options.remoteHasMore?.()),
    failed: () => Boolean(options.remoteFailed?.()) || navigationFailed(),
    activeMatch,
    openFind,
    setQuery,
    step,
    close,
    cancelPending,
    bindOwner,
    highlightPreview,
    clearCache: () => plainTextCache.clear(),
  };
}
