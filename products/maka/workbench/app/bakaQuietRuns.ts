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

export type TurnActivityTotals = {
  thoughts: number;
  tools: number;
  messages: number;
};

export type BakaTurnBodyItem<TWork, TVisible> =
  | { kind: 'work'; item: TWork }
  | { kind: 'visible'; item: TVisible };

export type BakaQuietTurnSlice<TWork, TVisible> = {
  turnKey: string;
  leadingVisible: readonly TVisible[];
  hasSummary: boolean;
  foldable: boolean;
  running: boolean;
  /** Turn body entries kept in exact transcript order so interleaved input never reorders. */
  bodyEntries: readonly BakaTurnBodyItem<TWork, TVisible>[];
  trailingVisible: readonly TVisible[];
  hasBakaReply: boolean;
};

export type BakaGroupedChatItem<TWork, TVisible> =
  | { kind: 'visible'; item: TVisible }
  | { kind: 'summary'; key: string; turnKey: string }
  | {
      kind: 'quietSummary';
      key: string;
      turnKeys: readonly string[];
      followedByBakaTurnId?: string;
      activePlaceholder?: boolean;
    }
  | {
      kind: 'quietTurn';
      key: string;
      groupKey: string;
      turnKey: string;
      index: number;
      total: number;
      replied: boolean;
    }
  | { kind: 'work'; item: TWork; nested: boolean }
  | { kind: 'bakaWorking'; key: 'baka/working' };

/** Distinct key prefix from single-turn `turn/<key>` so NSH <Each> remounts on kind transitions. */
export function quietGroupKey(anchorTurnKey: string): string {
  return `quiet/${anchorTurnKey}`;
}

/**
 * Collapse contiguous Baka background turns that have no visible messages between them
 * into a single summary entry. When a SendUser reply follows immediately, the preceding
 * quiet turns merge into that reply's single pre-reply work row.
 */
export function groupBakaChatTurns<TWork, TVisible>(input: {
  turns: readonly BakaQuietTurnSlice<TWork, TVisible>[];
  trailingWorkingPlaceholder: boolean;
  isGroupExpanded: (groupKey: string) => boolean;
  isSingleTurnExpanded: (turnKey: string) => boolean;
  isSubTurnExpanded: (turnKey: string) => boolean;
  previousQuietGroupKeys?: ReadonlySet<string> | readonly string[];
}): BakaGroupedChatItem<TWork, TVisible>[] {
  const result: BakaGroupedChatItem<TWork, TVisible>[] = [];
  let pending: BakaQuietTurnSlice<TWork, TVisible>[] = [];
  const previousGroupKeys = input.previousQuietGroupKeys
    ? input.previousQuietGroupKeys instanceof Set
      ? input.previousQuietGroupKeys
      : new Set(input.previousQuietGroupKeys)
    : undefined;
  const claimedGroupKeys = new Set<string>();

  const resolveGroupKey = (batch: readonly BakaQuietTurnSlice<TWork, TVisible>[]): string => {
    if (previousGroupKeys && previousGroupKeys.size > 0) {
      // Reuse the anchor closest to the tail so both prepending older pages and appending
      // live quiet turns keep the same NSH <Each> key; merges deterministically prefer the
      // newer group without colliding with unrelated groups.
      for (let i = batch.length - 1; i >= 0; i--) {
        const candidate = quietGroupKey(batch[i]!.turnKey);
        if (previousGroupKeys.has(candidate) && !claimedGroupKeys.has(candidate)) {
          claimedGroupKeys.add(candidate);
          return candidate;
        }
      }
    }
    for (const slice of batch) {
      const candidate = quietGroupKey(slice.turnKey);
      if (!claimedGroupKeys.has(candidate)) {
        claimedGroupKeys.add(candidate);
        return candidate;
      }
    }
    return quietGroupKey(batch[0]!.turnKey);
  };

  const flushPending = (options?: {
    followedByBakaTurnId?: string;
    activePlaceholder?: boolean;
  }) => {
    if (pending.length === 0) return;
    const batch = pending;
    pending = [];
    const activePlaceholder = options?.activePlaceholder === true;
    const followedByBakaTurnId = options?.followedByBakaTurnId;

    if (batch.length === 1 && !activePlaceholder) {
      const only = batch[0]!;
      result.push({
        kind: 'summary',
        key: `turn/${only.turnKey}`,
        turnKey: only.turnKey,
      });
      if (input.isSingleTurnExpanded(only.turnKey)) {
        for (const entry of only.bodyEntries) {
          if (entry.kind === 'work') {
            result.push({ kind: 'work', item: entry.item, nested: false });
          }
        }
      }
      return;
    }

    const groupKey = resolveGroupKey(batch);
    result.push({
      kind: 'quietSummary',
      key: groupKey,
      turnKeys: batch.map((slice) => slice.turnKey),
      ...(followedByBakaTurnId !== undefined ? { followedByBakaTurnId } : {}),
      ...(activePlaceholder ? { activePlaceholder: true } : {}),
    });

    if (input.isGroupExpanded(groupKey)) {
      const total = batch.length;
      for (let index = 0; index < total; index++) {
        const slice = batch[index]!;
        result.push({
          kind: 'quietTurn',
          key: `quiet-turn/${slice.turnKey}`,
          groupKey,
          turnKey: slice.turnKey,
          index,
          total,
          replied: slice.hasBakaReply,
        });
        if (input.isSubTurnExpanded(slice.turnKey)) {
          for (const entry of slice.bodyEntries) {
            if (entry.kind === 'work') {
              result.push({ kind: 'work', item: entry.item, nested: true });
            }
          }
        }
      }
    }
  };

  for (const slice of input.turns) {
    if (slice.leadingVisible.length > 0) {
      flushPending();
      for (const item of slice.leadingVisible) {
        result.push({ kind: 'visible', item });
      }
    }

    const hasMidTurnVisible = slice.bodyEntries.some((entry) => entry.kind === 'visible');
    const isEmptySilentSlice = !slice.hasSummary && slice.bodyEntries.length === 0;

    if (slice.hasSummary && slice.foldable && !hasMidTurnVisible) {
      pending.push(slice);
    } else if (!isEmptySilentSlice) {
      flushPending();
      if (slice.hasSummary) {
        result.push({
          kind: 'summary',
          key: `turn/${slice.turnKey}`,
          turnKey: slice.turnKey,
        });
      }
      const expandWork = !slice.foldable || input.isSingleTurnExpanded(slice.turnKey);
      for (const entry of slice.bodyEntries) {
        if (entry.kind === 'visible') {
          result.push({ kind: 'visible', item: entry.item });
        } else if (expandWork) {
          result.push({ kind: 'work', item: entry.item, nested: false });
        }
      }
    }

    if (slice.trailingVisible.length > 0) {
      flushPending({
        ...(slice.hasBakaReply ? { followedByBakaTurnId: slice.turnKey } : {}),
      });
      for (const item of slice.trailingVisible) {
        result.push({ kind: 'visible', item });
      }
    }
  }

  if (input.trailingWorkingPlaceholder) {
    if (pending.length > 0) {
      flushPending({ activePlaceholder: true });
    } else {
      result.push({ kind: 'bakaWorking', key: 'baka/working' });
    }
  } else {
    flushPending();
  }

  return result;
}

export type QuietTurnMetric = {
  turnKey: string;
  elapsedMs: number | null;
  counts: TurnActivityTotals;
  running: boolean;
  outcome: string | null;
};

export type QuietRunStats = {
  updates: number;
  totalMs: number | null;
  thoughts: number;
  tools: number;
  messages: number;
  running: boolean;
  activeTurnKey: string | null;
  failed: boolean;
  aborted: boolean;
};

export function aggregateQuietRunStats(input: {
  turns: readonly QuietTurnMetric[];
  activePlaceholder?: boolean;
}): QuietRunStats {
  let totalMs = 0;
  let hasDuration = false;
  let thoughts = 0;
  let tools = 0;
  let messages = 0;
  let activeTurnKey: string | null = null;
  let failed = false;

  for (const turn of input.turns) {
    if (turn.elapsedMs !== null && Number.isFinite(turn.elapsedMs) && turn.elapsedMs >= 0) {
      totalMs += turn.elapsedMs;
      hasDuration = true;
    }
    thoughts += turn.counts.thoughts;
    tools += turn.counts.tools;
    messages += turn.counts.messages;
    if (turn.running) activeTurnKey = turn.turnKey;
    if (turn.outcome === 'failed') failed = true;
  }

  const activePlaceholder = input.activePlaceholder === true;
  const running = activePlaceholder || activeTurnKey !== null;
  const lastOutcome = input.turns.at(-1)?.outcome ?? null;

  return {
    updates: input.turns.length + (activePlaceholder ? 1 : 0),
    totalMs: hasDuration ? totalMs : null,
    thoughts,
    tools,
    messages,
    running,
    activeTurnKey,
    failed: !running && failed,
    aborted: !running && lastOutcome === 'aborted',
  };
}

export type QuietRunLabels = {
  backgroundWork: string;
  updatesCount: (count: number) => string;
  toolsCount: (count: number) => string;
  messagesCount: (count: number) => string;
  thoughtsCount: (count: number) => string;
  formatDuration: (ms: number) => string;
};

export function substantiveActivityParts(
  counts: TurnActivityTotals,
  labels: Pick<QuietRunLabels, 'toolsCount' | 'messagesCount' | 'thoughtsCount'>,
): string[] {
  const parts: string[] = [];
  if (counts.tools > 0) parts.push(labels.toolsCount(counts.tools));
  if (counts.messages > 0) parts.push(labels.messagesCount(counts.messages));
  if (counts.tools === 0 && counts.messages === 0 && counts.thoughts > 0) {
    parts.push(labels.thoughtsCount(counts.thoughts));
  }
  return parts;
}

/** Semantic summary for a collapsed/settled quiet-run group (never includes token watermarks). */
export function formatQuietRunSummary(stats: QuietRunStats, labels: QuietRunLabels): string {
  const parts: string[] = [labels.backgroundWork, labels.updatesCount(stats.updates)];
  parts.push(...substantiveActivityParts(stats, labels));
  if (stats.totalMs !== null && stats.totalMs >= 1000) {
    parts.push(labels.formatDuration(stats.totalMs));
  }
  return parts.join(' · ');
}

/** Compact live metadata shown beside the active status text while a quiet run is still running. */
export function formatQuietRunLiveMeta(
  stats: QuietRunStats,
  labels: Pick<QuietRunLabels, 'updatesCount' | 'toolsCount' | 'formatDuration'>,
): string {
  const parts: string[] = [labels.updatesCount(stats.updates)];
  if (stats.tools > 0) parts.push(labels.toolsCount(stats.tools));
  if (stats.totalMs !== null && stats.totalMs >= 1000) {
    parts.push(labels.formatDuration(stats.totalMs));
  }
  return parts.join(' · ');
}

export type QuietTurnRowLabels = Pick<
  QuietRunLabels,
  'toolsCount' | 'messagesCount' | 'thoughtsCount' | 'formatDuration'
> & {
  stepIndex: (index: number) => string;
  replied: string;
  working: string;
};

/** Compact label for a single wake-up turn revealed inside an expanded quiet-run group. */
export function formatQuietTurnLabel(
  input: {
    index: number;
    replied: boolean;
    running: boolean;
    doing?: string | null;
    elapsedMs: number | null;
    counts: TurnActivityTotals;
    expanded: boolean;
    usageSummary?: string;
  },
  labels: QuietTurnRowLabels,
): string {
  const parts: string[] = [labels.stepIndex(input.index + 1)];
  if (input.replied) parts.push(labels.replied);
  if (input.running) {
    parts.push(input.doing || labels.working);
    if (input.elapsedMs !== null && input.elapsedMs >= 1000) {
      parts.push(labels.formatDuration(input.elapsedMs));
    }
    return parts.join(' · ');
  }
  parts.push(...substantiveActivityParts(input.counts, labels));
  if (input.elapsedMs !== null && input.elapsedMs >= 1000) {
    parts.push(labels.formatDuration(input.elapsedMs));
  }
  if (input.expanded && input.usageSummary) {
    parts.push(input.usageSummary);
  }
  return parts.join(' · ');
}
