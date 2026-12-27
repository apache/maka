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

import type {
  AgentHistoryRequestsInput_HistoryRowAddress as HistoryRowAddress,
  AgentHistoryRequestsOutput_AgentHistoryRequest as AgentHistoryRequest,
  AgentHistoryRequestsOutput_ModelUsage as ModelUsage,
} from '../../../../packages/plugin-sdk/src/generated/methods.js';
export type { AgentHistoryRequest };
import { compareHistoryOrder, historyTurnKey } from './history.ts';
import {
  displayOrder,
  isSettledToolResultRow,
  type ProcessProjection,
  type ProcessRow,
  type ToolRowTiming,
  type TurnPresentation,
} from './processGroups.ts';

export type ScopedTrajectoryRequest = {
  turnKey: string;
  request: AgentHistoryRequest;
  position?: HistoryRowAddress;
  through?: number;
};

export type TrajectoryRecordKind =
  | 'user'
  | 'assistant'
  | 'thinking'
  | 'tool'
  | 'subtool'
  | 'context'
  | 'system'
  | 'compaction'
  | 'failure';

export type TrajectoryDetailEntry =
  | {
      kind: 'trajectory-request';
      key: string;
      turnKey: string;
      requestIndex: number;
      request: AgentHistoryRequest;
      position?: HistoryRowAddress;
      through?: number;
    }
  | {
      kind: 'trajectory-record';
      key: string;
      turnKey: string | null;
      rowId: string;
      toolKey?: string;
      ancestorToolKeys: string[];
      subcallCount: number;
    };

export type TrajectoryEntry =
  | TrajectoryDetailEntry
  | {
      kind: 'trajectory-turn';
      key: string;
      turnKey: string;
      turnIndex: number;
      recordCount: number;
      requestCount: number;
      turn: TurnPresentation;
      rowId: string;
    };

export const trajectoryTurnKey = (turnKey: string) => `trajectory/turn/${turnKey}`;
export const trajectoryRecordKey = (rowId: string) => `trajectory/record/${rowId}`;
const trajectoryToolKey = (turnKey: string | null, toolId: string) =>
  JSON.stringify([turnKey, toolId]);

export function trajectoryRecordKind(
  row: Pick<ProcessRow, 'role' | 'field' | 'tool'>,
): TrajectoryRecordKind {
  if (row.tool) {
    return (row.tool.call?.ancestorToolUseIds.length ?? 0) > 0 ? 'subtool' : 'tool';
  }
  if (row.role === 'tool_call' || row.role === 'tool_result') return 'tool';
  if (row.field === 'thinking') return 'thinking';
  switch (row.role) {
    case 'user':
      return 'user';
    case 'assistant':
      return 'assistant';
    case 'compaction':
      return 'compaction';
    case 'system':
      return 'system';
    case 'context':
      return 'context';
    case 'failure':
      return 'failure';
    default:
      return 'context';
  }
}

export function toolRecordedDurationMs(row: Pick<ProcessRow, 'tool'>): number | undefined {
  const value = row.tool?.result?.details?.durationMs;
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : undefined;
}

export function resolveToolTiming(
  row: Pick<ProcessRow, 'role' | 'timestamp' | 'tool' | 'position'>,
  paired?: ToolRowTiming,
): { startedAt?: number; finishedAt?: number; durationMs?: number } {
  const recordedMs = toolRecordedDurationMs(row);
  const isSettledResult = isSettledToolResultRow(row);
  const finishedAt = paired?.finishedAt ?? (isSettledResult ? row.timestamp : undefined);
  let startedAt = paired?.startedAt ?? (row.role !== 'tool_result' ? row.timestamp : undefined);
  if (startedAt == null && finishedAt != null && recordedMs != null) {
    startedAt = finishedAt - recordedMs;
  }
  const resolvedFinishedAt =
    finishedAt ?? (startedAt != null && recordedMs != null ? startedAt + recordedMs : undefined);
  const durationMs =
    recordedMs ??
    (startedAt != null && resolvedFinishedAt != null && resolvedFinishedAt >= startedAt
      ? resolvedFinishedAt - startedAt
      : undefined);
  return { startedAt, finishedAt: resolvedFinishedAt, durationMs };
}

/** The ordered rows precede Chat's grouping, folding, and retry coalescing. */
export function projectTrajectory(
  projection: ProcessProjection,
  requests: readonly ScopedTrajectoryRequest[],
): TrajectoryEntry[] {
  const entries: TrajectoryEntry[] = [];
  const orderedRequests = requests.toSorted((a, b) =>
    compareHistoryOrder(a.request.order, b.request.order),
  );
  const firstRows = new Map<string, string>();
  for (const [rowId, row] of projection.rowsById) {
    const turn = historyTurnKey(row);
    if (turn !== undefined && !firstRows.has(turn)) firstRows.set(turn, rowId);
  }
  const turnEntries = new Map<string, Extract<TrajectoryEntry, { kind: 'trajectory-turn' }>>();
  let turnCounter = 0;
  let requestCounter = 0;

  const beginTurn = (turnKey: string) => {
    if (turnEntries.has(turnKey)) return;
    turnCounter += 1;
    const turnEntry: Extract<TrajectoryEntry, { kind: 'trajectory-turn' }> = {
      kind: 'trajectory-turn',
      key: trajectoryTurnKey(turnKey),
      turnKey,
      turnIndex: turnCounter,
      recordCount: 0,
      requestCount: 0,
      turn: projection.turns.get(turnKey)!,
      rowId: firstRows.get(turnKey)!,
    };
    turnEntries.set(turnKey, turnEntry);
    entries.push(turnEntry);
  };

  let nextRequest = 0;
  const emitRequest = ({ turnKey, request, position, through }: ScopedTrajectoryRequest) => {
    if (!firstRows.has(turnKey)) return;
    beginTurn(turnKey);
    requestCounter += 1;
    const owner = turnEntries.get(turnKey);
    if (owner) owner.requestCount += 1;
    entries.push({
      kind: 'trajectory-request',
      key: `trajectory/request/${JSON.stringify([turnKey, request.attemptId])}`,
      turnKey,
      requestIndex: requestCounter,
      request,
      position,
      through,
    });
  };

  const subcallCounts = new Map<string, number>();

  for (const [rowId, row] of projection.rowsById) {
    const order = displayOrder(row);
    while (
      nextRequest < orderedRequests.length &&
      (order === undefined ||
        compareHistoryOrder(orderedRequests[nextRequest].request.order, order) <= 0)
    ) {
      emitRequest(orderedRequests[nextRequest++]);
    }
    const turnKey = historyTurnKey(row) ?? null;
    if (turnKey !== null) beginTurn(turnKey);
    if (row.field === 'thinking' && !row.text.trim()) continue;
    if (turnKey !== null) {
      const owner = turnEntries.get(turnKey);
      if (owner) owner.recordCount += 1;
    }
    const tool = row.tool;
    const ancestorToolKeys =
      tool?.call?.ancestorToolUseIds.map((id) => trajectoryToolKey(turnKey, id)) ?? [];
    for (const ancestor of ancestorToolKeys) {
      subcallCounts.set(ancestor, (subcallCounts.get(ancestor) ?? 0) + 1);
    }
    entries.push({
      kind: 'trajectory-record',
      key: trajectoryRecordKey(rowId),
      rowId,
      turnKey,
      toolKey: tool ? trajectoryToolKey(turnKey, tool.toolUseId) : undefined,
      ancestorToolKeys,
      subcallCount: 0,
    });
  }
  for (; nextRequest < orderedRequests.length; nextRequest++)
    emitRequest(orderedRequests[nextRequest]);

  for (const entry of entries) {
    if (entry.kind === 'trajectory-record' && entry.toolKey) {
      entry.subcallCount = subcallCounts.get(entry.toolKey) ?? 0;
    }
  }
  return entries;
}

export function visibleTrajectory(
  entries: readonly TrajectoryEntry[],
  collapsed: ReadonlySet<string>,
  collapsedTools: ReadonlySet<string>,
  matches?: (entry: TrajectoryDetailEntry) => boolean,
): TrajectoryEntry[] {
  if (!matches)
    return entries.filter(
      (entry) =>
        entry.kind === 'trajectory-turn' ||
        ((entry.turnKey === null || !collapsed.has(entry.turnKey)) &&
          (entry.kind !== 'trajectory-record' ||
            !entry.ancestorToolKeys.some((key) => collapsedTools.has(key)))),
    );

  const visible = new Set<string>();
  const toolRows = new Map<string, string>();
  for (const entry of entries)
    if (entry.kind === 'trajectory-record' && entry.toolKey) toolRows.set(entry.toolKey, entry.key);
  let request: Extract<TrajectoryEntry, { kind: 'trajectory-request' }> | undefined;
  for (const entry of entries) {
    if (entry.kind === 'trajectory-turn') {
      request = undefined;
      continue;
    }
    if (entry.kind === 'trajectory-request') request = entry;
    if (!matches(entry)) continue;
    visible.add(entry.key);
    if (entry.kind === 'trajectory-record') {
      for (const ancestor of entry.ancestorToolKeys) {
        const key = toolRows.get(ancestor);
        if (key) visible.add(key);
      }
    }
    if (entry.turnKey !== null) {
      visible.add(trajectoryTurnKey(entry.turnKey));
      if (request?.turnKey === entry.turnKey) visible.add(request.key);
    }
  }
  return entries.filter((entry) => visible.has(entry.key));
}

export function trajectoryRecordMatches(
  row: Pick<ProcessRow, 'role' | 'field' | 'text' | 'tool'>,
  query: string,
  label: string,
): boolean {
  const fields = [label, row.role, row.field, row.text, row.tool?.call?.name];
  return fields.some((field) => field?.toLocaleLowerCase().includes(query));
}

export type TrajectoryRange = { start: number; end: number };
export type TrajectorySelection =
  | { kind: 'keys'; startKey: string; endKey: string }
  | { kind: 'time'; startMs: number; endMs: number };
export type TrajectoryZoomAnchor =
  | { kind: 'sequence'; anchorKey: string; offset: number; span: number }
  | { kind: 'time'; startMs: number; endMs: number };
export type TrajectoryTimelineMode = 'sequence' | 'duration';
export type TrajectoryTimelineLane = 0 | 1 | 2;
export type TrajectoryTimeGap = {
  rawStart: number;
  rawEnd: number;
  compressedAt: number;
  removedAfter: number;
};

export type TrajectoryTimelineSpan = {
  key: string;
  turnKey: string | null;
  lane: TrajectoryTimelineLane;
  kind: TrajectoryRecordKind | 'request';
  start: number;
  end: number;
  firstToken?: number;
  timestamp?: number;
  durationMs?: number;
  firstTokenMs?: number;
  outcome?: 'error' | 'aborted';
  running?: boolean;
};

export type TrajectoryTimelineBoundary = {
  key: string;
  turnKey: string;
  turnIndex: number;
  at: number;
};

export type TrajectoryTimeline = {
  mode: TrajectoryTimelineMode;
  domain: TrajectoryRange | null;
  spans: TrajectoryTimelineSpan[];
  turnBoundaries: TrajectoryTimelineBoundary[];
  timeGaps?: readonly TrajectoryTimeGap[];
};

export function trajectoryOverlaps(range: TrajectoryRange, start: number, end = start): boolean {
  if (end > start && range.end > range.start) {
    return start < range.end && end > range.start;
  }
  return start <= range.end && end >= range.start;
}

export function trajectoryZoom(
  domain: TrajectoryRange,
  center: number,
  span: number,
): TrajectoryRange {
  const fullSpan = domain.end - domain.start;
  const width = Math.min(fullSpan, Math.max(1, Math.round(span)));
  const start = Math.max(
    domain.start,
    Math.min(domain.end - width, Math.round(center - width / 2)),
  );
  return { start, end: start + width };
}

function laneForKind(kind: TrajectoryRecordKind | 'request'): TrajectoryTimelineLane {
  if (kind === 'tool' || kind === 'subtool') return 2;
  if (
    kind === 'request' ||
    kind === 'assistant' ||
    kind === 'thinking' ||
    kind === 'compaction' ||
    kind === 'failure'
  ) {
    return 1;
  }
  return 0;
}

type TimelineRowInfo = Pick<ProcessRow, 'role' | 'field' | 'tool' | 'timestamp' | 'position'>;

export function trajectoryTimeline(
  entries: readonly TrajectoryEntry[],
  rowsById?: ReadonlyMap<string, TimelineRowInfo>,
  mode: TrajectoryTimelineMode = 'sequence',
  toolTiming?: ReadonlyMap<string, ToolRowTiming>,
): TrajectoryTimeline {
  const turnMeta = new Map<string, { key: string; turnIndex: number }>();
  for (const entry of entries) {
    if (entry.kind === 'trajectory-turn') {
      turnMeta.set(entry.turnKey, { key: entry.key, turnIndex: entry.turnIndex });
    }
  }

  if (mode === 'sequence') {
    const spans: TrajectoryTimelineSpan[] = [];
    const turnBoundaries: TrajectoryTimelineBoundary[] = [];
    const seenTurns = new Set<string>();

    const markTurn = (turnKey: string | null, at: number) => {
      if (turnKey === null || seenTurns.has(turnKey)) return;
      seenTurns.add(turnKey);
      const meta = turnMeta.get(turnKey);
      if (meta) turnBoundaries.push({ key: meta.key, turnKey, turnIndex: meta.turnIndex, at });
    };

    for (const entry of entries) {
      if (entry.kind === 'trajectory-request') {
        const { startedAt, firstTokenAt, finished } = entry.request;
        const durationMs =
          startedAt != null && finished ? Math.max(0, finished.at - startedAt) : undefined;
        const firstTokenMs =
          startedAt != null && firstTokenAt != null && firstTokenAt >= startedAt
            ? firstTokenAt - startedAt
            : undefined;
        const ttftRatio =
          firstTokenMs != null && durationMs != null && durationMs > 0
            ? Math.min(1, firstTokenMs / durationMs)
            : undefined;
        const seq = spans.length;
        markTurn(entry.turnKey, seq);
        spans.push({
          key: entry.key,
          turnKey: entry.turnKey,
          lane: 1,
          kind: 'request',
          start: seq,
          end: seq + 1,
          firstToken: ttftRatio != null ? seq + ttftRatio : undefined,
          timestamp: startedAt ?? undefined,
          durationMs,
          firstTokenMs,
          outcome:
            finished?.outcome === 'error' || finished?.outcome === 'aborted'
              ? finished.outcome
              : undefined,
          running: finished == null,
        });
      } else if (entry.kind === 'trajectory-record') {
        const row = rowsById?.get(entry.rowId);
        if (!row) continue;
        const kind = trajectoryRecordKind(row);
        const seq = spans.length;
        markTurn(entry.turnKey, seq);
        const isError = Boolean(
          row.tool?.result?.isError ||
            row.tool?.result?.settlement === 'rejected' ||
            row.role === 'failure',
        );
        const timing = row.tool
          ? resolveToolTiming(row, toolTiming?.get(entry.rowId))
          : { startedAt: row.timestamp, finishedAt: undefined, durationMs: undefined };
        spans.push({
          key: entry.key,
          turnKey: entry.turnKey,
          lane: laneForKind(kind),
          kind,
          start: seq,
          end: seq + 1,
          timestamp: timing.startedAt ?? timing.finishedAt,
          durationMs: timing.durationMs,
          outcome: isError ? 'error' : undefined,
          running: Boolean(row.tool?.call?.pending && !row.tool?.result),
        });
      }
    }

    const domain = spans.length > 0 ? { start: 0, end: spans.length } : null;
    return { mode, domain, spans, turnBoundaries };
  }

  type RawSpan = TrajectoryTimelineSpan & { rawStart: number; rawEnd: number; rawFirst?: number };
  const raw: RawSpan[] = [];
  for (const entry of entries) {
    if (entry.kind === 'trajectory-request' && entry.request.startedAt != null) {
      const { startedAt, firstTokenAt, finished } = entry.request;
      const rawEnd = Math.max(startedAt, finished?.at ?? firstTokenAt ?? startedAt);
      const durationMs = finished ? Math.max(0, finished.at - startedAt) : undefined;
      const firstTokenMs =
        firstTokenAt != null && firstTokenAt >= startedAt ? firstTokenAt - startedAt : undefined;
      raw.push({
        key: entry.key,
        turnKey: entry.turnKey,
        lane: 1,
        kind: 'request',
        start: startedAt,
        end: rawEnd,
        rawStart: startedAt,
        rawEnd,
        rawFirst:
          firstTokenAt != null && firstTokenAt >= startedAt && firstTokenAt <= rawEnd
            ? firstTokenAt
            : undefined,
        timestamp: startedAt,
        durationMs,
        firstTokenMs,
        outcome:
          finished?.outcome === 'error' || finished?.outcome === 'aborted'
            ? finished.outcome
            : undefined,
        running: finished == null,
      });
    } else if (entry.kind === 'trajectory-record') {
      const row = rowsById?.get(entry.rowId);
      if (!row) continue;
      const timing = row.tool
        ? resolveToolTiming(row, toolTiming?.get(entry.rowId))
        : { startedAt: row.timestamp, finishedAt: undefined, durationMs: undefined };
      const rawStart = timing.startedAt ?? timing.finishedAt;
      if (rawStart == null) continue;
      const rawEnd =
        timing.finishedAt != null && timing.finishedAt >= rawStart ? timing.finishedAt : rawStart;
      const kind = trajectoryRecordKind(row);
      const isError = Boolean(
        row.tool?.result?.isError ||
          row.tool?.result?.settlement === 'rejected' ||
          row.role === 'failure',
      );
      raw.push({
        key: entry.key,
        turnKey: entry.turnKey,
        lane: laneForKind(kind),
        kind,
        start: rawStart,
        end: rawEnd,
        rawStart,
        rawEnd,
        timestamp: rawStart,
        durationMs: timing.durationMs,
        outcome: isError ? 'error' : undefined,
        running: Boolean(row.tool?.call?.pending && !row.tool?.result),
      });
    }
  }

  if (raw.length === 0) {
    return { mode, domain: null, spans: [], turnBoundaries: [] };
  }

  const ordered = raw
    .map((item, idx) => ({ item, idx }))
    .toSorted((a, b) => a.item.rawStart - b.item.rawStart || a.idx - b.idx)
    .map(({ item }) => item);

  let activeMs = 0;
  let unionEnd = ordered[0].rawStart;
  for (const item of ordered) {
    const start = Math.max(item.rawStart, unionEnd);
    if (item.rawEnd > start) activeMs += item.rawEnd - start;
    if (item.rawEnd > unionEnd) unionEnd = item.rawEnd;
  }
  const maxIdleGapMs = Math.min(3_000, Math.max(400, Math.round(activeMs * 0.04)));

  let removedIdle = 0;
  let coveredUntil: number | null = null;
  const spans: TrajectoryTimelineSpan[] = [];
  const turnBoundaries: TrajectoryTimelineBoundary[] = [];
  const timeGaps: TrajectoryTimeGap[] = [];
  const seenTurns = new Set<string>();

  for (const item of ordered) {
    if (coveredUntil !== null && item.rawStart > coveredUntil + maxIdleGapMs) {
      const gapRawStart = coveredUntil + maxIdleGapMs;
      const gapRawEnd = item.rawStart;
      const removedBefore = removedIdle;
      removedIdle += gapRawEnd - gapRawStart;
      timeGaps.push({
        rawStart: gapRawStart,
        rawEnd: gapRawEnd,
        compressedAt: gapRawStart - removedBefore,
        removedAfter: removedIdle,
      });
    }
    const start = item.rawStart - removedIdle;
    const end = item.rawEnd - removedIdle;
    const firstToken = item.rawFirst != null ? item.rawFirst - removedIdle : undefined;
    if (coveredUntil === null || item.rawEnd > coveredUntil) {
      coveredUntil = item.rawEnd;
    }
    if (item.turnKey !== null && !seenTurns.has(item.turnKey)) {
      seenTurns.add(item.turnKey);
      const meta = turnMeta.get(item.turnKey);
      if (meta)
        turnBoundaries.push({
          key: meta.key,
          turnKey: item.turnKey,
          turnIndex: meta.turnIndex,
          at: start,
        });
    }
    spans.push({
      key: item.key,
      turnKey: item.turnKey,
      lane: item.lane,
      kind: item.kind,
      start,
      end,
      firstToken,
      timestamp: item.timestamp,
      durationMs: item.durationMs,
      firstTokenMs: item.firstTokenMs,
      outcome: item.outcome,
      running: item.running,
    });
  }

  let first = Infinity;
  let last = -Infinity;
  for (const span of spans) {
    first = Math.min(first, span.start);
    last = Math.max(last, span.start, span.end, span.firstToken ?? span.start);
  }
  const domain = Number.isFinite(first) ? { start: first, end: Math.max(first + 1, last) } : null;
  return { mode, domain, spans, turnBoundaries, timeGaps };
}

function rawToCompressed(rawMs: number, gaps: readonly TrajectoryTimeGap[] | undefined): number {
  if (!gaps || gaps.length === 0) return rawMs;
  for (let i = gaps.length - 1; i >= 0; i--) {
    const gap = gaps[i];
    if (rawMs >= gap.rawStart) {
      return rawMs <= gap.rawEnd ? gap.compressedAt : rawMs - gap.removedAfter;
    }
  }
  return rawMs;
}

function compressedToRaw(
  compressed: number,
  gaps: readonly TrajectoryTimeGap[] | undefined,
): number {
  if (!gaps || gaps.length === 0) return compressed;
  for (let i = gaps.length - 1; i >= 0; i--) {
    const gap = gaps[i];
    if (compressed >= gap.compressedAt) {
      return compressed + gap.removedAfter;
    }
  }
  return compressed;
}

export function trajectorySelectionFromRange(
  timeline: TrajectoryTimeline,
  range: TrajectoryRange,
): TrajectorySelection | null {
  if (timeline.mode === 'duration') {
    if (timeline.domain === null || range.end <= range.start) return null;
    const startMs = compressedToRaw(Math.min(range.start, range.end), timeline.timeGaps);
    const endMs = compressedToRaw(Math.max(range.start, range.end), timeline.timeGaps);
    return { kind: 'time', startMs, endMs };
  }
  let firstKey: string | null = null;
  let lastKey: string | null = null;
  for (const span of timeline.spans) {
    if (!trajectoryOverlaps(range, span.start, span.end)) continue;
    if (firstKey === null) firstKey = span.key;
    lastKey = span.key;
  }
  return firstKey !== null && lastKey !== null
    ? { kind: 'keys', startKey: firstKey, endKey: lastKey }
    : null;
}

export function trajectorySelectionRange(
  timeline: TrajectoryTimeline,
  selection: TrajectorySelection | null,
): TrajectoryRange | null {
  if (selection === null || timeline.domain === null) return null;
  if (selection.kind === 'time') {
    if (timeline.mode !== 'duration') return null;
    const start = rawToCompressed(selection.startMs, timeline.timeGaps);
    const end = rawToCompressed(selection.endMs, timeline.timeGaps);
    const lo = Math.min(start, end);
    const hi = Math.max(start, end);
    if (hi < timeline.domain.start || lo > timeline.domain.end) return null;
    return {
      start: Math.max(timeline.domain.start, lo),
      end: Math.min(timeline.domain.end, hi),
    };
  }
  let startSpan: TrajectoryTimelineSpan | undefined;
  let endSpan: TrajectoryTimelineSpan | undefined;
  for (const span of timeline.spans) {
    if (span.key === selection.startKey) startSpan = span;
    if (span.key === selection.endKey) endSpan = span;
  }
  const a = startSpan ?? endSpan;
  const b = endSpan ?? startSpan;
  if (!a || !b) return null;
  return { start: Math.min(a.start, b.start), end: Math.max(a.end, b.end) };
}

export function trajectoryZoomAnchorFromRange(
  timeline: TrajectoryTimeline,
  range: TrajectoryRange,
): TrajectoryZoomAnchor | null {
  if (timeline.domain === null || range.end <= range.start) return null;
  if (range.end - range.start >= timeline.domain.end - timeline.domain.start) return null;
  if (timeline.mode === 'duration') {
    return {
      kind: 'time',
      startMs: compressedToRaw(range.start, timeline.timeGaps),
      endMs: compressedToRaw(range.end, timeline.timeGaps),
    };
  }
  if (timeline.spans.length === 0) return null;
  const idx = Math.max(0, Math.min(timeline.spans.length - 1, Math.floor(range.start)));
  const anchor = timeline.spans[idx];
  return {
    kind: 'sequence',
    anchorKey: anchor.key,
    offset: range.start - anchor.start,
    span: Math.max(1, range.end - range.start),
  };
}

export function trajectoryZoomAnchorRange(
  timeline: TrajectoryTimeline,
  anchor: TrajectoryZoomAnchor | null,
): TrajectoryRange | null {
  const all = timeline.domain;
  if (anchor === null || all === null) return null;
  if (anchor.kind === 'time') {
    if (timeline.mode !== 'duration') return null;
    const start = rawToCompressed(anchor.startMs, timeline.timeGaps);
    const end = rawToCompressed(anchor.endMs, timeline.timeGaps);
    const lo = Math.max(all.start, Math.min(start, end));
    const hi = Math.min(all.end, Math.max(start, end));
    if (hi <= lo || hi - lo >= all.end - all.start) return null;
    return trajectoryZoom(all, (lo + hi) / 2, hi - lo);
  }
  if (timeline.mode !== 'sequence') return null;
  const span = timeline.spans.find((item) => item.key === anchor.anchorKey);
  if (!span) return null;
  const start = span.start + anchor.offset;
  const end = start + anchor.span;
  const width = end - start;
  if (width >= all.end - all.start) return null;
  return trajectoryZoom(all, (start + end) / 2, width);
}

export function trajectoryHitTest(
  spans: readonly TrajectoryTimelineSpan[],
  view: TrajectoryRange,
  width: number,
  mode: TrajectoryTimelineMode,
  localX: number,
  localY: number,
  trackHeight: number,
): TrajectoryTimelineSpan | null {
  if (spans.length === 0 || width <= 0) return null;
  const viewSpan = Math.max(1e-6, view.end - view.start);
  const toX = (value: number) =>
    Math.min(width, Math.max(0, ((value - view.start) / viewSpan) * width));
  const targetLane: TrajectoryTimelineLane =
    localY < trackHeight / 3 ? 0 : localY < (trackHeight * 2) / 3 ? 1 : 2;
  const gap = mode === 'sequence' ? 1 : 0;

  let laneBest: TrajectoryTimelineSpan | null = null;
  let laneDist = Infinity;
  let anyBest: TrajectoryTimelineSpan | null = null;
  let anyDist = Infinity;

  for (let i = spans.length - 1; i >= 0; i--) {
    const item = spans[i];
    const bx = Math.min(Math.max(0, width - 3), toX(item.start));
    const bw = Math.max(3, toX(item.end) - bx - gap);
    const dist = localX < bx ? bx - localX : localX > bx + bw ? localX - (bx + bw) : 0;
    if (item.lane === targetLane && dist === 0) return item;
    if (item.lane === targetLane && dist <= 4 && dist < laneDist) {
      laneBest = item;
      laneDist = dist;
    }
    if (dist <= 8 && dist < anyDist) {
      anyBest = item;
      anyDist = dist;
    }
  }
  return laneBest ?? anyBest;
}

export function trajectoryTimelineKeysInRange(
  timeline: TrajectoryTimeline,
  range: TrajectoryRange | null,
): ReadonlySet<string> | null {
  if (range === null) return null;
  const keys = new Set<string>();
  for (const span of timeline.spans) {
    if (trajectoryOverlaps(range, span.start, span.end)) {
      keys.add(span.key);
    }
  }
  return keys;
}

export function trajectoryTimelineTurnsInRange(
  timeline: TrajectoryTimeline,
  range: TrajectoryRange | null,
): ReadonlySet<string> | null {
  if (range === null) return null;
  const turns = new Set<string>();
  for (const span of timeline.spans) {
    if (span.turnKey !== null && trajectoryOverlaps(range, span.start, span.end)) {
      turns.add(span.turnKey);
    }
  }
  return turns;
}

export type TokenBarSegment = {
  key: 'input' | 'cacheRead' | 'cacheWrite' | 'output' | 'reasoning';
  count: number;
  share: number;
};

// input_tokens includes cache_read_tokens + cache_write_tokens and output_tokens
// includes reasoning_tokens (plugins/agent/facts/src/pricing.rs).
export function trajectoryTokenBreakdown(usage: ModelUsage | null | undefined): TokenBarSegment[] {
  if (!usage) return [];
  const cacheRead = Math.max(0, usage.cache_read_tokens ?? 0);
  const cacheWrite = Math.max(0, usage.cache_write_tokens ?? 0);
  const uncachedInput = Math.max(0, (usage.input_tokens ?? 0) - cacheRead - cacheWrite);
  const reasoning = Math.max(0, usage.reasoning_tokens ?? 0);
  const nonReasoningOutput = Math.max(0, (usage.output_tokens ?? 0) - reasoning);

  const candidates: Array<{ key: TokenBarSegment['key']; count: number }> = [
    { key: 'input', count: uncachedInput },
    { key: 'cacheRead', count: cacheRead },
    { key: 'cacheWrite', count: cacheWrite },
    { key: 'output', count: nonReasoningOutput },
    { key: 'reasoning', count: reasoning },
  ];
  const parts = candidates.filter((part) => part.count > 0);

  const total = parts.reduce((sum, part) => sum + part.count, 0);
  if (total <= 0) return [];
  return parts.map((part) => ({ ...part, share: part.count / total }));
}

export function trajectoryRequestThroughput(
  finished: AgentHistoryRequest['finished'],
): number | null {
  const outTokens = finished?.usage?.output_tokens;
  const modelTimeMs = finished?.modelTimeMs;
  if (outTokens == null || outTokens < 0 || modelTimeMs == null || modelTimeMs <= 0) {
    return null;
  }
  return (outTokens * 1000) / modelTimeMs;
}
