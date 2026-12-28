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

import { describeBakaReplyMessages, type BakaTranscriptMessage } from './bakaTranscriptCore.ts';

export type CompactHeaderDisplayEntry =
  | { readonly kind: 'summary'; readonly key: string; readonly turnKey: string }
  | {
      readonly kind: 'quietSummary';
      readonly key: string;
      readonly turnKeys: readonly string[];
      readonly followedByBakaTurnId?: string;
    }
  | {
      readonly kind: 'quietTurn';
      readonly key: string;
      readonly groupKey: string;
      readonly turnKey: string;
    }
  | {
      readonly kind: 'process';
      readonly key: string;
      readonly group: { readonly turnKey: string };
      readonly nested?: boolean;
    }
  | {
      readonly kind: 'row';
      readonly key: string;
      readonly turnKey?: string;
      readonly work?: boolean;
      readonly nested?: boolean;
    }
  | { readonly kind: 'baka'; readonly key: string; readonly turnId: string }
  | { readonly kind: string; readonly key: string };

export type MergedSummaryHeaderMap = {
  readonly summaryToBakaTurnId: ReadonlyMap<string, string>;
  readonly bakaTurnIdToSummaryKey: ReadonlyMap<string, string>;
};

export type BakaReplyFirstGroupHeader = {
  readonly groupIndex: number;
  readonly firstVisibleSequence: number;
  readonly workerSessionId: string | undefined;
  readonly groupHasDiscovery: boolean;
  readonly firstVisibleAt: number | undefined;
};

export type InlineSummaryEmphasis = 'muted' | 'emphasized';

export type BakaHeaderLayout = {
  readonly stackRecord: boolean;
  readonly stackSummary: boolean;
  readonly compactTrailing: boolean;
};

const EMPTY_MERGED_HEADERS: MergedSummaryHeaderMap = {
  summaryToBakaTurnId: new Map(),
  bakaTurnIdToSummaryKey: new Map(),
};

export function firstVisibleBakaGroupHeader(
  messages: readonly BakaTranscriptMessage[],
  isVisible: (message: BakaTranscriptMessage) => boolean,
): BakaReplyFirstGroupHeader | null {
  if (messages.length === 0) return null;
  const layouts = describeBakaReplyMessages(messages, isVisible);
  for (const message of messages) {
    const layout = layouts.get(message.sequence);
    if (!layout?.isFirstVisibleInGroup) continue;
    return {
      groupIndex: layout.groupIndex,
      firstVisibleSequence: message.sequence,
      workerSessionId: layout.workerSessionId,
      groupHasDiscovery: layout.groupHasDiscovery,
      firstVisibleAt: layout.groupFirstVisibleAt,
    };
  }
  return null;
}

export function isTurnSummaryMergeable(input: {
  readonly foldable: boolean;
  readonly outcome: string | null;
}): boolean {
  if (!input.foldable) return false;
  return input.outcome !== 'failed' && input.outcome !== 'aborted';
}

function isOwnedExpandedWorkEntry(entry: CompactHeaderDisplayEntry, turnKey: string): boolean {
  if (entry.kind === 'process' && 'group' in entry) {
    return entry.group.turnKey === turnKey && !entry.nested;
  }
  if (entry.kind === 'row' && 'work' in entry) {
    return entry.work === true && entry.turnKey === turnKey && !entry.nested;
  }
  return false;
}

export function resolveMergedSummaryHeaders(
  entries: readonly CompactHeaderDisplayEntry[],
  options: {
    readonly enabled: boolean;
    readonly hasVisibleBakaReply: (turnId: string) => boolean;
    readonly isSummaryMergeable: (turnKey: string) => boolean;
    readonly hasBoundaryBeforeEntry?: (entryKey: string) => boolean;
  },
): MergedSummaryHeaderMap {
  if (!options.enabled || entries.length < 2) return EMPTY_MERGED_HEADERS;

  const summaryToBakaTurnId = new Map<string, string>();
  const bakaTurnIdToSummaryKey = new Map<string, string>();

  for (let i = 0; i < entries.length; i += 1) {
    const entry = entries[i]!;
    if (entry.kind !== 'summary' || !('turnKey' in entry)) continue;
    if (!options.isSummaryMergeable(entry.turnKey)) continue;

    let cursor = i + 1;
    while (cursor < entries.length && isOwnedExpandedWorkEntry(entries[cursor]!, entry.turnKey)) {
      cursor += 1;
    }

    const next = entries[cursor];
    if (
      next &&
      next.kind === 'baka' &&
      'turnId' in next &&
      next.turnId === entry.turnKey &&
      !bakaTurnIdToSummaryKey.has(next.turnId) &&
      !options.hasBoundaryBeforeEntry?.(next.key) &&
      options.hasVisibleBakaReply(next.turnId)
    ) {
      summaryToBakaTurnId.set(entry.key, next.turnId);
      bakaTurnIdToSummaryKey.set(next.turnId, entry.key);
    }
  }

  return { summaryToBakaTurnId, bakaTurnIdToSummaryKey };
}

export function resolveMergedScrollTargetKey(
  key: string,
  merged: MergedSummaryHeaderMap,
  isSummaryExpanded: (turnId: string) => boolean,
): string {
  if (!key.startsWith('baka/')) return key;
  const turnId = key.slice('baka/'.length);
  const summaryKey = merged.bakaTurnIdToSummaryKey.get(turnId);
  if (!summaryKey || isSummaryExpanded(turnId)) return key;
  return summaryKey;
}

export function resolveInlineSummaryEmphasis(input: {
  readonly expanded: boolean;
  readonly running: boolean;
  readonly settling?: boolean;
  readonly outcome?: string | null;
  readonly touchOrTerminal?: boolean;
}): InlineSummaryEmphasis {
  if (
    input.expanded ||
    input.running ||
    input.settling ||
    input.outcome === 'failed' ||
    input.outcome === 'aborted' ||
    input.touchOrTerminal
  ) {
    return 'emphasized';
  }
  return 'muted';
}

export function resolveBakaHeaderLayout(input: {
  readonly width: number;
  readonly showRecord: boolean;
  readonly hasInlineSummary: boolean;
  readonly hasTrailing: boolean;
}): BakaHeaderLayout {
  const { width, showRecord, hasInlineSummary, hasTrailing } = input;
  const recordStackThreshold =
    hasInlineSummary && hasTrailing ? 540 : hasInlineSummary || hasTrailing ? 460 : 340;
  const stackRecord = showRecord && width < recordStackThreshold;
  const stackSummary = hasInlineSummary && hasTrailing && width < 340;
  const compactTrailing = hasTrailing && (hasInlineSummary ? width < 560 : width < 480);
  return { stackRecord, stackSummary, compactTrailing };
}
