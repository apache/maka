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

export interface FindTextRange {
  start: number;
  end: number;
}

export type FindMatchMode = 'literal' | 'terms';

export interface SegmentSearchHighlight {
  readonly ranges: readonly FindTextRange[];
  readonly current: number | null;
}

export interface SearchHighlightPartBinding {
  /** Stable ranges for this part; does not depend on active match stepping. */
  ranges(): readonly FindTextRange[];
  /** Local index of the active match within this part, or null. */
  current(): number | null;
  /** Revision token bound to the document snapshot that produced `ranges()`. */
  version(): string | null;
  /** Combined highlight snapshot for plain-text inline renderers. */
  highlight(): SegmentSearchHighlight | null;
  onRef(ref: { revealRange(range: FindTextRange): void } | null | undefined): void;
  dispose(): void;
}

export type BindSearchHighlight = (segmentKey: string) => SearchHighlightPartBinding;

export type PreviewSearchHighlighter = (
  previewText: string,
  ownerKey?: string,
) => SegmentSearchHighlight | null;

export interface HighlightRun {
  readonly text: string;
  readonly kind: 'plain' | 'match' | 'current';
  /** UTF-16 offset relative to the input string. */
  readonly offset: number;
}

export interface SearchableSegment {
  readonly entryKey: string;
  readonly ownerKey?: string;
  readonly rowId?: string;
  readonly segmentKey: string;
  readonly ranges: readonly FindTextRange[];
}

export interface ConversationFindMatch {
  readonly globalIndex: number;
  readonly entryKey: string;
  readonly ownerKey: string;
  readonly rowId?: string;
  readonly segmentKey: string;
  readonly localIndex: number;
  readonly range: FindTextRange;
}

export interface ConversationFindIndex {
  readonly matches: readonly ConversationFindMatch[];
  readonly byPart: ReadonlyMap<string, readonly FindTextRange[]>;
}

export interface RemoteFindMatch<TTarget = unknown> {
  readonly key: string;
  readonly placement: 'before' | 'after';
  readonly target: TTarget;
}

export type UnifiedFindItem<TTarget = unknown> =
  | { readonly kind: 'loaded'; readonly match: ConversationFindMatch }
  | { readonly kind: 'remote'; readonly remote: RemoteFindMatch<TTarget> };

export const EMPTY_FIND_RANGES: readonly FindTextRange[] = Object.freeze([]);

export function searchPartKey(entryKey: string, segmentKey: string): string {
  return `${entryKey}\0${segmentKey}`;
}

/**
 * Case-insensitive non-overlapping UTF-16 ranges of `query` inside `text`.
 * Returns an empty array when `query` is empty or whitespace-only.
 */
/**
 * Aligns JS lowercasing with Rust `regex` Unicode simple case folding for
 * 1:1 code-point equivalents (final sigma ς -> σ, long s ſ -> s, micro sign µ -> μ)
 * without altering UTF-16 code-unit lengths.
 */
function foldSimpleUnicodeCase(value: string): string {
  const lowered = value.toLowerCase();
  if (!/[\u03c2\u017f\u00b5]/.test(lowered)) return lowered;
  return lowered
    .replace(/\u03c2/g, '\u03c3')
    .replace(/\u017f/g, 's')
    .replace(/\u00b5/g, '\u03bc');
}

export function findLiteralRanges(text: string, query: string): FindTextRange[] {
  if (!text || !query || !query.trim()) return [];
  const needle = foldSimpleUnicodeCase(query);
  const haystack = foldSimpleUnicodeCase(text);
  if (haystack.length !== text.length) {
    return findCaseInsensitiveFallback(text, haystack, [needle]);
  }
  const ranges: FindTextRange[] = [];
  let at = haystack.indexOf(needle, 0);
  while (at >= 0) {
    ranges.push({ start: at, end: at + needle.length });
    at = haystack.indexOf(needle, at + needle.length);
  }
  return ranges;
}

/**
 * Case-insensitive non-overlapping UTF-16 ranges matching any of `terms`.
 * Earlier-starting and longer matches win when terms overlap.
 */
export function findTermRanges(text: string, terms: readonly string[]): FindTextRange[] {
  if (!text || terms.length === 0) return [];
  const normalized = Array.from(
    new Set(terms.map((term) => term.trim()).filter((term) => term.length > 0)),
  );
  if (normalized.length === 0) return [];
  if (normalized.length === 1) return findLiteralRanges(text, normalized[0]!);

  const haystack = foldSimpleUnicodeCase(text);
  const needles = normalized.map(foldSimpleUnicodeCase);
  return haystack.length === text.length
    ? findDisjointRanges(haystack, needles)
    : findCaseInsensitiveFallback(text, haystack, needles);
}

// Advance each term past the last accepted match, not past its own rejected hits.
function findDisjointRanges(
  haystack: string,
  needles: string[],
  starts?: number[],
  ends?: number[],
): FindTextRange[] {
  const ranges: FindTextRange[] = [];
  const pending = needles.map((needle) => ({ needle, at: haystack.indexOf(needle) }));
  let cursor = 0;
  while (cursor < haystack.length) {
    let best: FindTextRange | undefined;
    let next = cursor;
    for (const candidate of pending) {
      if (candidate.at < 0) continue;
      if (candidate.at < cursor) candidate.at = haystack.indexOf(candidate.needle, cursor);
      if (candidate.at < 0) continue;
      const limit = candidate.at + candidate.needle.length;
      const start = starts?.[candidate.at] ?? candidate.at;
      const end = ends?.[limit - 1] ?? limit;
      if (!best || start < best.start || (start === best.start && end > best.end)) {
        best = { start, end };
        next = limit;
      }
    }
    if (!best) break;
    ranges.push(best);
    cursor = next;
    // A match can end partway through an expanded character such as İ.
    while (starts && cursor < starts.length && starts[cursor]! < best.end) cursor++;
  }
  return ranges;
}

/**
 * Finds keyword ranges in `text` according to `mode`.
 * In `terms` mode (from multi-word recall queries), prefers exact phrase matches
 * when present in `text`, otherwise highlights each individual term.
 */
export function findQueryRanges(
  text: string,
  query: string,
  mode: FindMatchMode = 'literal',
  terms?: readonly string[],
): FindTextRange[] {
  if (!text) return [];
  if (mode === 'literal') return findLiteralRanges(text, query);
  const literal = findLiteralRanges(text, query.trim());
  if (literal.length > 0) return literal;
  const effectiveTerms =
    terms && terms.length > 0
      ? terms
      : query
          .trim()
          .split(/\s+/)
          .filter((item) => item.length > 0);
  return findTermRanges(text, effectiveTerms);
}

/**
 * Preserves original UTF-16 code-point boundaries when `toLowerCase()` changes
 * code-unit length (for example U+0130 Turkish dotted capital I -> "i\u0307").
 */
function findCaseInsensitiveFallback(
  text: string,
  haystack: string,
  needles: string[],
): FindTextRange[] {
  if (!needles.some((needle) => haystack.includes(needle))) return [];
  let perCodePointLower = '';
  const unitStartToOriginal: number[] = [];
  const unitEndToOriginal: number[] = [];
  for (let i = 0; i < text.length; ) {
    const code = text.codePointAt(i)!;
    const width = code > 0xffff ? 2 : 1;
    const folded = foldSimpleUnicodeCase(text.slice(i, i + width));
    for (let j = 0; j < folded.length; j += 1) {
      unitStartToOriginal.push(i);
      unitEndToOriginal.push(i + width);
    }
    perCodePointLower += folded;
    i += width;
  }

  const searchTarget =
    haystack.length === unitStartToOriginal.length ? haystack : perCodePointLower;

  return findDisjointRanges(searchTarget, needles, unitStartToOriginal, unitEndToOriginal);
}

export function splitHighlightRuns(
  text: string,
  ranges: readonly FindTextRange[],
  currentLocalIndex: number | null,
): HighlightRun[] {
  if (!text) return [];
  if (ranges.length === 0) return [{ text, kind: 'plain', offset: 0 }];
  const runs: HighlightRun[] = [];
  let cursor = 0;
  for (let index = 0; index < ranges.length; index += 1) {
    const range = ranges[index]!;
    const start = Math.max(cursor, Math.min(text.length, range.start));
    const end = Math.max(start, Math.min(text.length, range.end));
    if (start > cursor) {
      runs.push({ text: text.slice(cursor, start), kind: 'plain', offset: cursor });
    }
    if (end > start) {
      runs.push({
        text: text.slice(start, end),
        kind: index === currentLocalIndex ? 'current' : 'match',
        offset: start,
      });
      cursor = end;
    }
  }
  if (cursor < text.length) {
    runs.push({ text: text.slice(cursor), kind: 'plain', offset: cursor });
  }
  return runs;
}

export interface SourceFragmentSlice {
  readonly offset: number;
  readonly text: string;
  readonly kind: 'plain' | 'match' | 'current';
}

/**
 * Splits SourceText fragments against ranges indexed in the concatenated
 * fragment text, preserving each slice's `textSource` offset.
 */
function utf8ByteLength(text: string): number {
  let length = 0;
  for (let i = 0; i < text.length; ) {
    const code = text.codePointAt(i)!;
    const width = code > 0xffff ? 2 : 1;
    length += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
    i += width;
  }
  return length;
}

export function splitSourceFragments(
  fragments: readonly { readonly offset: number; readonly text: string }[],
  ranges: readonly FindTextRange[],
  currentLocalIndex: number | null,
): SourceFragmentSlice[] {
  if (fragments.length === 0) return [];
  if (ranges.length === 0) {
    return fragments.map((fragment) => ({
      offset: fragment.offset,
      text: fragment.text,
      kind: 'plain',
    }));
  }
  const out: SourceFragmentSlice[] = [];
  let textCursor = 0;
  let rangeIndex = 0;
  for (const fragment of fragments) {
    const fragStart = textCursor;
    const fragEnd = fragStart + fragment.text.length;
    while (rangeIndex < ranges.length && ranges[rangeIndex]!.end <= fragStart) {
      rangeIndex += 1;
    }
    let localCursor = 0;
    let localByteOffset = fragment.offset;
    let scan = rangeIndex;
    while (scan < ranges.length && ranges[scan]!.start < fragEnd) {
      const range = ranges[scan]!;
      const relStart = Math.max(localCursor, range.start - fragStart);
      const relEnd = Math.min(fragment.text.length, range.end - fragStart);
      if (relStart > localCursor) {
        const slice = fragment.text.slice(localCursor, relStart);
        out.push({
          offset: localByteOffset,
          text: slice,
          kind: 'plain',
        });
        localByteOffset += utf8ByteLength(slice);
      }
      if (relEnd > relStart) {
        const slice = fragment.text.slice(relStart, relEnd);
        out.push({
          offset: localByteOffset,
          text: slice,
          kind: scan === currentLocalIndex ? 'current' : 'match',
        });
        localByteOffset += utf8ByteLength(slice);
        localCursor = relEnd;
      }
      if (range.end <= fragEnd) scan += 1;
      else break;
    }
    if (localCursor < fragment.text.length) {
      out.push({
        offset: localByteOffset,
        text: fragment.text.slice(localCursor),
        kind: 'plain',
      });
    }
    textCursor = fragEnd;
  }
  return out;
}

export function buildConversationFindIndex(
  segments: readonly SearchableSegment[],
): ConversationFindIndex {
  const matches: ConversationFindMatch[] = [];
  const byPart = new Map<string, readonly FindTextRange[]>();
  for (const segment of segments) {
    if (segment.ranges.length === 0) continue;
    const ownerKey = segment.ownerKey ?? segment.entryKey;
    byPart.set(searchPartKey(ownerKey, segment.segmentKey), segment.ranges);
    for (let localIndex = 0; localIndex < segment.ranges.length; localIndex += 1) {
      matches.push({
        globalIndex: matches.length,
        entryKey: segment.entryKey,
        ownerKey,
        rowId: segment.rowId,
        segmentKey: segment.segmentKey,
        localIndex,
        range: segment.ranges[localIndex]!,
      });
    }
  }
  return { matches, byPart };
}

export function buildUnifiedFindItems<TTarget>(
  loaded: readonly ConversationFindMatch[],
  remote: readonly RemoteFindMatch<TTarget>[],
): UnifiedFindItem<TTarget>[] {
  const before: UnifiedFindItem<TTarget>[] = [];
  const after: UnifiedFindItem<TTarget>[] = [];
  for (const item of remote) {
    if (item.placement === 'before') before.push({ kind: 'remote', remote: item });
    else after.push({ kind: 'remote', remote: item });
  }
  const middle: UnifiedFindItem<TTarget>[] = loaded.map((match) => ({ kind: 'loaded', match }));
  return [...before, ...middle, ...after];
}

export function rangesForPart(
  index: ConversationFindIndex | null,
  ownerKey: string,
  segmentKey: string,
): readonly FindTextRange[] {
  if (!index) return EMPTY_FIND_RANGES;
  return index.byPart.get(searchPartKey(ownerKey, segmentKey)) ?? EMPTY_FIND_RANGES;
}

export function currentForPart(
  activeMatch: ConversationFindMatch | null,
  ownerKey: string,
  segmentKey: string,
): number | null {
  if (!activeMatch) return null;
  return activeMatch.ownerKey === ownerKey && activeMatch.segmentKey === segmentKey
    ? activeMatch.localIndex
    : null;
}

export function highlightForPart(
  index: ConversationFindIndex | null,
  activeMatch: ConversationFindMatch | null,
  ownerKey: string,
  segmentKey: string,
): SegmentSearchHighlight | null {
  const ranges = rangesForPart(index, ownerKey, segmentKey);
  if (ranges.length === 0) return null;
  return { ranges, current: currentForPart(activeMatch, ownerKey, segmentKey) };
}

export function stepFindMatchIndex(current: number, total: number, delta: -1 | 1): number {
  if (total <= 0) return -1;
  if (current < 0 || current >= total) return delta > 0 ? 0 : total - 1;
  return (current + delta + total) % total;
}

export function shouldLoadMoreOnStep(
  current: number,
  total: number,
  delta: -1 | 1,
  hasMore: boolean,
): boolean {
  if (!hasMore) return false;
  if (total <= 0) return true;
  if (current < 0 || current >= total) return false;
  return delta < 0 ? current === 0 : current === total - 1;
}

export function resolveStepAfterLoadMore<TTarget>(options: {
  items: readonly UnifiedFindItem<TTarget>[];
  previousRemoteKeys: ReadonlySet<string>;
  fallbackIndex: number;
  delta: -1 | 1;
}): number {
  const { items, previousRemoteKeys, fallbackIndex, delta } = options;
  if (items.length === 0) return -1;
  let firstAdded = -1;
  let lastAdded = -1;
  for (let idx = 0; idx < items.length; idx += 1) {
    const item = items[idx]!;
    if (item.kind === 'remote' && !previousRemoteKeys.has(item.remote.key)) {
      if (firstAdded === -1) firstAdded = idx;
      lastAdded = idx;
    }
  }
  if (firstAdded >= 0) {
    return delta > 0 ? firstAdded : lastAdded;
  }
  return stepFindMatchIndex(fallbackIndex, items.length, delta);
}

export function resolveActiveFindIndex<TTarget>(options: {
  items: readonly UnifiedFindItem<TTarget>[];
  previous: ConversationFindMatch | null;
  preferredEntryKey?: string | null;
  preferredRowId?: string | null;
  preferredRemoteKey?: string | null;
  preferLastInPreferred?: boolean;
}): number {
  const {
    items,
    previous,
    preferredEntryKey,
    preferredRowId,
    preferredRemoteKey,
    preferLastInPreferred,
  } = options;
  if (items.length === 0) return -1;

  const findPreferred = (predicate: (item: UnifiedFindItem<TTarget>) => boolean) => {
    if (preferLastInPreferred) {
      for (let i = items.length - 1; i >= 0; i -= 1) {
        if (predicate(items[i]!)) return i;
      }
      return -1;
    }
    return items.findIndex(predicate);
  };

  if (preferredRowId) {
    const byRow = findPreferred(
      (item) => item.kind === 'loaded' && item.match.rowId === preferredRowId,
    );
    if (byRow >= 0) return byRow;
  }
  if (preferredEntryKey) {
    const byEntry = findPreferred(
      (item) => item.kind === 'loaded' && item.match.entryKey === preferredEntryKey,
    );
    if (byEntry >= 0) return byEntry;
  }
  if (preferredRemoteKey) {
    const byRemote = items.findIndex(
      (item) => item.kind === 'remote' && item.remote.key === preferredRemoteKey,
    );
    if (byRemote >= 0) return byRemote;
  }
  if (previous) {
    const exact = items.findIndex(
      (item) =>
        item.kind === 'loaded' &&
        item.match.entryKey === previous.entryKey &&
        item.match.ownerKey === previous.ownerKey &&
        item.match.segmentKey === previous.segmentKey &&
        item.match.range.start === previous.range.start &&
        item.match.range.end === previous.range.end,
    );
    if (exact >= 0) return exact;
    const sameSegment = items.findIndex(
      (item) =>
        item.kind === 'loaded' &&
        item.match.entryKey === previous.entryKey &&
        item.match.ownerKey === previous.ownerKey &&
        item.match.segmentKey === previous.segmentKey &&
        item.match.localIndex === previous.localIndex,
    );
    if (sameSegment >= 0) return sameSegment;
    const sameEntry = items.findIndex(
      (item) => item.kind === 'loaded' && item.match.entryKey === previous.entryKey,
    );
    if (sameEntry >= 0) return sameEntry;
  }
  const firstLoaded = items.findIndex((item) => item.kind === 'loaded');
  return firstLoaded >= 0 ? firstLoaded : -1;
}

/**
 * Finds a loaded match belonging specifically to the resolved remote target
 * (`preferredRowId` when present, otherwise `preferredEntryKey`), returning -1
 * instead of falling back to an unrelated message.
 */
export function findLoadedTargetIndex<TTarget>(options: {
  items: readonly UnifiedFindItem<TTarget>[];
  preferredEntryKey?: string | null;
  preferredRowId?: string | null;
  preferLastInPreferred?: boolean;
}): number {
  const { items, preferredEntryKey, preferredRowId, preferLastInPreferred } = options;
  if (items.length === 0) return -1;
  const findMatch = (predicate: (item: UnifiedFindItem<TTarget>) => boolean) => {
    if (preferLastInPreferred) {
      for (let i = items.length - 1; i >= 0; i -= 1) {
        if (predicate(items[i]!)) return i;
      }
      return -1;
    }
    return items.findIndex(predicate);
  };
  if (preferredRowId) {
    return findMatch((item) => item.kind === 'loaded' && item.match.rowId === preferredRowId);
  }
  if (preferredEntryKey) {
    return findMatch((item) => item.kind === 'loaded' && item.match.entryKey === preferredEntryKey);
  }
  return -1;
}

export type RemoteRevealResult =
  | {
      readonly kind: 'revealed';
      readonly entryKey?: string;
      readonly rowId?: string;
      readonly partial?: boolean;
    }
  | { readonly kind: 'not_visible' }
  | { readonly kind: 'unavailable' };

export type RemoteRevealOutcome =
  | { readonly kind: 'located'; readonly index: number }
  | { readonly kind: 'reject' }
  | { readonly kind: 'retryable' };

/**
 * Classifies the outcome of a remote reveal attempt so transient/incomplete loads remain
 * retryable while confirmed non-visible targets or complete-load visible-text mismatches
 * are excluded for the rest of the current query.
 */
export function resolveRemoteRevealOutcome<TTarget>(options: {
  result: RemoteRevealResult;
  items: readonly UnifiedFindItem<TTarget>[];
  preferLastInPreferred?: boolean;
}): RemoteRevealOutcome {
  const { result, items, preferLastInPreferred } = options;
  if (result.kind === 'unavailable') return { kind: 'retryable' };
  if (result.kind === 'not_visible') return { kind: 'reject' };
  const next = findLoadedTargetIndex({
    items,
    preferredEntryKey: result.entryKey,
    preferredRowId: result.rowId,
    preferLastInPreferred,
  });
  const item = next >= 0 ? (items[next] ?? null) : null;
  if (item?.kind === 'loaded') {
    return { kind: 'located', index: next };
  }
  return result.partial ? { kind: 'retryable' } : { kind: 'reject' };
}

/**
 * Matches NSH TextView's built-in amber highlight palette (`SEARCH_MATCH`) so
 * plain-text messages and Markdown TextViews share one visual language.
 */
export function searchMatchBackground(dark: boolean, current: boolean): string {
  if (dark) return current ? 'rgba(161, 73, 6, 0.55)' : 'rgba(161, 73, 6, 0.25)';
  return current ? 'rgba(251, 191, 36, 0.55)' : 'rgba(251, 191, 36, 0.25)';
}

/** Bounded LRU cache for parsed Markdown plain text, bypassing unstable streaming prefixes. */
export class BoundedPlainTextCache {
  private readonly entries = new Map<string, string>();
  private readonly maxEntries: number;

  constructor(maxEntries = 512) {
    this.maxEntries = maxEntries;
  }

  getOrCompute(key: string, cacheable: boolean, compute: () => string): string {
    if (!cacheable) return compute();
    const existing = this.entries.get(key);
    if (existing !== undefined) {
      this.entries.delete(key);
      this.entries.set(key, existing);
      return existing;
    }
    const value = compute();
    if (this.entries.size >= this.maxEntries) {
      const oldest = this.entries.keys().next().value;
      if (oldest !== undefined) this.entries.delete(oldest);
    }
    this.entries.set(key, value);
    return value;
  }

  clear(): void {
    this.entries.clear();
  }
}

export interface CachedRowSegments {
  readonly signature: string;
  readonly text: string;
  readonly segments: readonly SearchableSegment[];
  readonly updatedAt: number;
}

/** Per-row segment cache with optional trailing throttle for actively streaming rows. */
export class RowFindSegmentCache {
  private querySignature = '';
  private readonly entries = new Map<string, CachedRowSegments>();

  prepareQuery(querySignature: string): void {
    if (this.querySignature !== querySignature) {
      this.querySignature = querySignature;
      this.entries.clear();
    }
  }

  getOrCompute(
    key: string,
    signature: string,
    options: {
      text?: string;
      streaming: boolean;
      now: number;
      throttleMs: number;
      onThrottleDeferred?: (delayMs: number) => void;
    },
    compute: () => readonly SearchableSegment[],
  ): readonly SearchableSegment[] {
    const text = options.text ?? '';
    const existing = this.entries.get(key);
    if (existing) {
      if (existing.signature === signature && existing.text === text) return existing.segments;
      if (options.streaming && options.throttleMs > 0) {
        const elapsed = options.now - existing.updatedAt;
        if (elapsed >= 0 && elapsed < options.throttleMs) {
          options.onThrottleDeferred?.(options.throttleMs - elapsed);
          return existing.segments;
        }
      }
    }
    const segments = compute();
    this.entries.set(key, { signature, text, segments, updatedAt: options.now });
    return segments;
  }

  prune(activeKeys: ReadonlySet<string>): void {
    for (const key of this.entries.keys()) {
      if (!activeKeys.has(key)) this.entries.delete(key);
    }
  }

  clear(): void {
    this.querySignature = '';
    this.entries.clear();
  }
}
