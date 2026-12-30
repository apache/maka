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

import {
  activityMessage,
  historyRowKey,
  historyTurnKey,
  compareHistoryOrder,
  stableRowId,
  type Row,
} from './history.ts';
import type { HistoryOrder, HistoryRowAddress } from '../../../../packages/plugin-sdk/src/index.js';
import { resolveToolPresentation } from './runtimeSnapshotCardCore.ts';
import {
  latestToolActivity,
  runningToolActivityTitle,
  type RunningToolCall,
  type ToolActivity,
} from './toolActivity.ts';

/** Source identity, ordering, failure text and whether text has appeared. */
export type ProcessRow = Pick<
  Row,
  | 'messageId'
  | 'field'
  | 'role'
  | 'text'
  | 'position'
  | 'order'
  | 'tool'
  | 'turnId'
  | 'importedTurn'
  | 'timestamp'
  | 'timing'
  | 'foldedWork'
  | 'work'
  | 'finalOutput'
  | 'finalAnswer'
  | 'sourceCitation'
  | 'citation'
  | 'citationAnchor'
  | 'runId'
  | 'origin'
  | 'metadataThrough'
  | 'sequence'
  | 'startSequence'
  | 'preview'
  | 'modelPart'
  | 'recommendations'
>;
export type ProcessActivity = Pick<
  ToolActivity,
  'toolUseId' | 'turnId' | 'stepId' | 'attemptId' | 'startSequence' | 'previewOrder'
>;

export type MemberRef =
  | { kind: 'row'; rowId: string; toolUseId?: string }
  | { kind: 'activity'; toolUseId: string };
export type ProcessGroup = {
  kind: 'process';
  key: string;
  turnKey: string;
  members: MemberRef[];
  rowIds: string[];
  toolIds: string[];
  workRowId?: string;
  recommendations?: NonNullable<Row['recommendations']>;
  /** A presentation boundary, never evidence that a tool effect settled. */
  closed: boolean;
};
export type MessageEntry = {
  kind: 'message';
  key: string;
  rowId: string;
  processTurnKey?: string;
  /** How many identical failures in a row this entry stands for, when more than one. */
  repeats?: number;
};
export type ProcessEntry = ProcessGroup | MessageEntry;
export type TurnPresentation = {
  turnKey: string;
  imported?: boolean;
  timing: Row['timing'] | null;
  foldedWork?: Row['foldedWork'];
  active: boolean;
  finalOutputIds: string[];
  /** Trailing assistant text until more work arrives or history identifies the final output. */
  answerOutputIds: string[];
  finalAnswerStarted: boolean;
  interleavedInput: boolean;
  /** Whether the turn did anything besides its final answer: steps or text between them. */
  worked: boolean;
};
export type ToolRowTiming = { startedAt?: number; finishedAt?: number };

export function isSettledToolResultRow(
  row: Pick<ProcessRow, 'role' | 'tool' | 'position'>,
): boolean {
  if (row.role !== 'tool_result' || !row.tool?.result) return false;
  if (row.position && row.tool.result.position) {
    return historyRowKey(row.position) === historyRowKey(row.tool.result.position);
  }
  return true;
}

export type ProcessProjection = {
  entries: ProcessEntry[];
  turns: Map<string, TurnPresentation>;
  rowsById: Map<string, ProcessRow>;
  toolTiming: Map<string, ToolRowTiming>;
};

export function turnOutcome(turn: TurnPresentation): string | null {
  return turn.finalOutputIds.length > 0 ? 'completed' : (turn.timing?.finished?.outcome ?? null);
}

export function turnWorkFold(
  turn: TurnPresentation,
  terminal: boolean,
): 'unavailable' | 'open' | 'closed' {
  if (turn.imported) return turn.worked ? 'closed' : 'unavailable';
  const outcome = turnOutcome(turn);
  if (turn.foldedWork) return 'closed';
  if (!turn.worked || turn.interleavedInput || (outcome !== null && outcome !== 'completed'))
    return 'unavailable';
  if (turn.finalAnswerStarted) return 'closed';
  if (outcome === 'completed' && (!turn.active || turn.finalOutputIds.length > 0)) return 'closed';
  return terminal ? 'unavailable' : 'open';
}

/** A completed answer needs a work header only when it has work to describe. */
export function showTurnSummary(turn: TurnPresentation, terminal: boolean): boolean {
  const outcome = turnOutcome(turn);
  if (turn.imported || outcome === 'completed') return turn.worked;
  return !terminal || outcome !== null || turnWorkFold(turn, terminal) === 'closed';
}

type ThoughtRow = Pick<Row, 'position' | 'field' | 'tool' | 'text' | 'work'>;

/** Latest non-empty thought for a process group: unpersisted live text, or its summary tail. */
export function groupThought(
  group: ProcessGroup,
  row: (id: string) => ThoughtRow | undefined,
): string | null {
  const work = group.workRowId ? row(group.workRowId)?.work : undefined;
  for (let at = group.rowIds.length - 1; at >= 0; at -= 1) {
    const item = row(group.rowIds[at]);
    if (!item || (work && item.position !== undefined)) continue;
    if (!item.tool && item.field === 'thinking') {
      const text = item.text.trim();
      if (text) return text;
    }
  }
  return work?.lastThought?.text.trim() || null;
}

/** Latest active-group thought for a folded running turn. */
export function turnThought(
  groups: readonly ProcessGroup[],
  row: (id: string) => ThoughtRow | undefined,
): string | null {
  const open = groups.findLast((group) => !group.closed);
  return open ? groupThought(open, row) : null;
}

/** Whether a group's latest recorded or unpersisted step is a thought. */
export function groupLatestIsThought(
  group: ProcessGroup,
  row: (id: string) => ThoughtRow | undefined,
): boolean {
  const lastRow = row(group.rowIds.at(-1) ?? '');
  const work =
    lastRow && lastRow.position === undefined
      ? undefined
      : group.workRowId
        ? row(group.workRowId)?.work
        : undefined;
  if (work) return work.last.kind === 'thought';
  return Boolean(lastRow && !lastRow.tool && lastRow.field === 'thinking');
}

/**
 * Tool presentation key for a process group's icon, or `undefined` when the group has no tool
 * (thoughts wear no icon). Returns `null` when a tool is present without a presentation key.
 */
export function groupLatestToolPresentation(
  group: ProcessGroup,
  row: (id: string) => Pick<Row, 'tool' | 'work'> | undefined,
): string | null | undefined {
  for (let at = group.rowIds.length - 1; at >= 0; at -= 1) {
    const item = row(group.rowIds[at]);
    if (item?.tool) return resolveToolPresentation(item.tool.call) ?? null;
  }
  const work = group.workRowId ? row(group.workRowId)?.work : undefined;
  if (!work) return undefined;
  if (work.last.kind === 'tool') {
    return work.last.presentation ?? resolveToolPresentation(work.lastCall) ?? null;
  }
  if (work.tools > 0) {
    return work.lastToolPresentation ?? resolveToolPresentation(work.lastCall) ?? null;
  }
  return undefined;
}

export function resolvedWorkKinds(work: Row['work'] | undefined) {
  if (!work) return [];
  const fallbackPresentation =
    work.tools === 1 ? (resolveToolPresentation(work.lastCall) ?? null) : null;
  if (!fallbackPresentation) return work.kinds;
  return work.kinds.map((kind) =>
    kind.kind === 'tool' && !kind.presentation
      ? { ...kind, presentation: fallbackPresentation }
      : kind,
  );
}

/** Whether a process group contains any agent/automation messages (used for its leading icon). */
export function groupHasAgentMessages(
  group: ProcessGroup,
  row: (id: string) => Pick<Row, 'origin' | 'work'> | undefined,
): boolean {
  const work = group.workRowId ? row(group.workRowId)?.work : undefined;
  if (work && work.messages > 0) return true;
  for (const id of group.rowIds) {
    const item = row(id);
    if (item && activityMessage(item.origin)) return true;
  }
  return false;
}

function isActiveCodeModeChild(
  tool: Pick<ToolActivity, 'toolUseId'>,
  call: NonNullable<NonNullable<Row['tool']>['call']>,
  hasResult = false,
): boolean {
  return (
    call.origin === 'code_mode' &&
    call.pending === true &&
    !hasResult &&
    call.ancestorToolUseIds.includes(tool.toolUseId)
  );
}

export function canonicalCallForTool(
  tool: Pick<ToolActivity, 'toolUseId'>,
  groups: readonly ProcessGroup[],
  row: (id: string) => Pick<Row, 'tool' | 'work' | 'position' | 'metadataThrough'> | undefined,
) {
  for (let g = groups.length - 1; g >= 0; g -= 1) {
    const group = groups[g];
    const workRow = group.workRowId ? row(group.workRowId) : undefined;
    const work = workRow?.work;
    const workCall = work?.lastCall;
    const workMatch =
      workCall && (work.lastToolUseId === tool.toolUseId || isActiveCodeModeChild(tool, workCall))
        ? workCall
        : undefined;

    let stepMatch:
      | {
          call: NonNullable<NonNullable<Row['tool']>['call']>;
          row: Pick<Row, 'tool' | 'work' | 'position' | 'metadataThrough'>;
        }
      | undefined;
    const rowIds = group.rowIds;
    for (let i = rowIds.length - 1; i >= 0; i -= 1) {
      const stepRow = row(rowIds[i]);
      if (!stepRow) continue;
      const candidate = stepRow.tool;
      if (!candidate?.call) continue;
      if (candidate.toolUseId === tool.toolUseId) {
        stepMatch = { call: candidate.call, row: stepRow };
        break;
      }
      if (!isActiveCodeModeChild(tool, candidate.call, Boolean(candidate.result))) continue;
      // Ignore cached persisted step rows older than the WorkGroup summary or already
      // superseded by a settled `work.lastCall` for the same child.
      if (
        stepRow.position !== undefined &&
        workRow &&
        ((workRow.metadataThrough != null &&
          stepRow.metadataThrough != null &&
          stepRow.metadataThrough < workRow.metadataThrough) ||
          (work?.lastToolUseId === candidate.toolUseId && !workCall?.pending))
      )
        continue;
      stepMatch = { call: candidate.call, row: stepRow };
      break;
    }

    if (workMatch && stepMatch) {
      if (
        stepMatch.row.position === undefined ||
        (stepMatch.row.metadataThrough != null &&
          workRow?.metadataThrough != null &&
          stepMatch.row.metadataThrough > workRow.metadataThrough)
      )
        return stepMatch.call;
      return workMatch;
    }
    if (workMatch) return workMatch;
    if (stepMatch) return stepMatch.call;
  }
  return undefined;
}

/**
 * Whether a live ToolActivity belongs to this process group, including outer Code Mode
 * callers hidden from the rendered `rowIds`/`toolIds` lists once child steps load.
 */
export function groupOwnsToolActivity(
  group: ProcessGroup,
  toolUseId: string,
  row: (id: string) => Pick<Row, 'tool' | 'work'> | undefined,
): boolean {
  if (group.toolIds.includes(toolUseId)) return true;
  if (group.members.some((member) => member.toolUseId === toolUseId)) return true;
  for (let i = group.rowIds.length - 1; i >= 0; i -= 1) {
    const call = row(group.rowIds[i])?.tool?.call;
    if (call?.origin === 'code_mode' && call.ancestorToolUseIds.includes(toolUseId)) return true;
  }
  const work = group.workRowId ? row(group.workRowId)?.work : undefined;
  return Boolean(
    work &&
      (work.firstToolUseId === toolUseId ||
        work.lastToolUseId === toolUseId ||
        work.lastCall?.ancestorToolUseIds.includes(toolUseId)),
  );
}

export function activeGroupToolActivity(
  group: ProcessGroup,
  active: ToolActivity[],
  runId: ToolActivity['runId'] | null,
  turnId: string | null,
  row: (id: string) => Pick<Row, 'tool' | 'work'> | undefined,
): ToolActivity | undefined {
  return latestToolActivity(
    active.filter((item) => groupOwnsToolActivity(group, item.toolUseId, row)),
    runId,
    turnId,
  );
}

function freshPendingGroupCall(
  group: ProcessGroup,
  row: (id: string) => Pick<Row, 'tool' | 'work' | 'position' | 'metadataThrough'> | undefined,
  workRow: Pick<Row, 'tool' | 'work' | 'position' | 'metadataThrough'> | undefined,
) {
  const work = workRow?.work;
  const workCall = work?.lastCall;
  for (let i = group.rowIds.length - 1; i >= 0; i -= 1) {
    const stepRow = row(group.rowIds[i]);
    if (!stepRow) continue;
    const candidate = stepRow.tool;
    if (!candidate?.call?.pending || candidate.result) continue;
    if (
      stepRow.position !== undefined &&
      workRow &&
      ((workRow.metadataThrough != null &&
        stepRow.metadataThrough != null &&
        stepRow.metadataThrough < workRow.metadataThrough) ||
        (work?.lastToolUseId === candidate.toolUseId && !workCall?.pending))
    )
      continue;
    return candidate.call;
  }
  return undefined;
}

/** Active-state title for a process group's header, shared by desktop and terminal layouts. */
export function resolveActiveGroupTitle(input: {
  group: ProcessGroup;
  activity: {
    kind: 'working' | 'thinking' | 'response' | 'waiting_for_user' | 'retrying';
    detail: string;
    rowId?: string;
  };
  tool: ToolActivity | undefined;
  row: (
    id: string,
  ) => Pick<Row, 'tool' | 'work' | 'position' | 'metadataThrough' | 'field' | 'text'> | undefined;
  desktop: boolean;
  /** Descriptive summary of steps already in this group, preferred over generic "Working…" when idle between steps. */
  fallbackTitle?: string;
  labels: {
    waitingForUser: string;
    waitingToRetry: string;
    analyzing: string;
    working: string;
    preparing: string;
    running: string;
    displayText: Parameters<typeof runningToolActivityTitle>[2]['displayText'];
    activityTitle(call: RunningToolCall): string;
  };
}): string {
  const { group, activity, tool, row, desktop, fallbackTitle, labels } = input;
  if (activity.kind === 'waiting_for_user') return labels.waitingForUser;
  if (activity.kind === 'retrying') return labels.waitingToRetry;
  if (tool) {
    return runningToolActivityTitle(tool, canonicalCallForTool(tool, [group], row), labels);
  }
  if (activity.kind === 'thinking' && activity.rowId && group.rowIds.includes(activity.rowId)) {
    return desktop
      ? labels.analyzing
      : labels.analyzing + (activity.detail ? ' · ' + activity.detail : '');
  }
  if (groupLatestIsThought(group, row)) return labels.analyzing;
  const lastRow = row(group.rowIds.at(-1) ?? '');
  const workRow =
    lastRow && lastRow.position === undefined
      ? undefined
      : group.workRowId
        ? row(group.workRowId)
        : undefined;
  const work = workRow?.work;
  const latest =
    work && !work.lastCall?.pending
      ? (freshPendingGroupCall(group, row, workRow) ?? work.lastCall)
      : work
        ? work.lastCall
        : lastRow?.tool?.call;
  return latest ? labels.activityTitle(latest) : fallbackTitle || labels.working;
}

/**
 * On desktop, suppress a redundant empty/generic "Working…" group header when the
 * parent TurnSummary row directly above it is already displaying the live working state.
 */
export function shouldSuppressRedundantWorkingGroup(input: {
  desktop: boolean;
  active: boolean;
  open: boolean;
  hasThoughtPeek: boolean;
  hasLiveTools: boolean;
  hasRecommendations: boolean;
  foldable: boolean;
  title: string;
  genericWorkingLabel: string;
}): boolean {
  return (
    input.desktop &&
    input.active &&
    !input.open &&
    !input.hasThoughtPeek &&
    !input.hasLiveTools &&
    !input.hasRecommendations &&
    !input.foldable &&
    input.title === input.genericWorkingLabel
  );
}

export function displayOrder(row: ProcessRow): HistoryOrder | undefined {
  if (row.order) return row.order;
  const sequence = row.startSequence ?? row.sequence;
  return sequence === undefined ? undefined : { path: [sequence], itemIndex: 0 };
}
function compareOptionalOrder(
  left: HistoryOrder | undefined,
  right: HistoryOrder | undefined,
): number {
  if (left === undefined) return right === undefined ? 0 : 1;
  if (right === undefined) return -1;
  return compareHistoryOrder(left, right);
}

function emptyThinking(row: ProcessRow): boolean {
  return (row.field === 'thinking' || row.role === 'thinking') && !/\S/.test(row.text);
}

function stepKey(row: ProcessRow): string | undefined {
  if (!row.modelPart) return undefined;
  const p = row.position;
  const source = p && p.kind !== 'live' ? [p.kind, p.path, p.snapshot] : 'live';
  return JSON.stringify([source, row.modelPart.stepId, row.modelPart.attemptId]);
}
/** Canonical step seats take precedence over previews within the same source. */
export function orderProcessRows<T extends ProcessRow>(rows: readonly T[]): T[] {
  const seats = new Map<string, HistoryOrder>();
  const anchors = new Map<string, HistoryOrder>();
  for (const row of rows) {
    const key = stepKey(row);
    const order = displayOrder(row);
    if (key && order) {
      const target = row.preview ? anchors : seats;
      const old = target.get(key);
      if (old === undefined || compareHistoryOrder(order, old) < 0) target.set(key, order);
    }
  }
  for (const [step, anchor] of anchors) if (!seats.has(step)) seats.set(step, anchor);
  return rows.toSorted((left, right) => {
    const lkey = stepKey(left),
      rkey = stepKey(right);
    if (lkey !== undefined && lkey === rkey && left.modelPart && right.modelPart)
      return (
        left.modelPart.ordinal - right.modelPart.ordinal ||
        Number(!left.work) - Number(!right.work) ||
        Number(left.field === 'body') - Number(right.field === 'body')
      );
    const order = compareOptionalOrder(
      lkey === undefined ? displayOrder(left) : seats.get(lkey),
      rkey === undefined ? displayOrder(right) : seats.get(rkey),
    );
    if (order) return order;
    if (left.preview && right.preview)
      return (
        left.preview.stepOrder - right.preview.stepOrder ||
        left.preview.ordinal - right.preview.ordinal
      );
    return (
      (left.order?.itemIndex ?? 0) - (right.order?.itemIndex ?? 0) ||
      Number(left.field === 'body') - Number(right.field === 'body')
    );
  });
}

/** Compare only the small live set; a text delta keeps its original source seat. */
export function sameProcessRows(
  left: readonly ProcessRow[],
  right: readonly ProcessRow[],
): boolean {
  return (
    left.length === right.length &&
    left.every((row, index) => {
      const next = right[index];
      return (
        stableRowId(row) === stableRowId(next) &&
        row.role === next.role &&
        row.origin?.kind === next.origin?.kind &&
        (row.role !== 'failure' || row.text === next.text) &&
        (row.role !== 'assistant' ||
          row.field !== 'body' ||
          Boolean(row.text) === Boolean(next.text)) &&
        row.field === next.field &&
        emptyThinking(row) === emptyThinking(next) &&
        row.turnId === next.turnId &&
        row.importedTurn === next.importedTurn &&
        compareOptionalOrder(displayOrder(row), displayOrder(next)) === 0 &&
        row.modelPart?.stepId === next.modelPart?.stepId &&
        row.modelPart?.attemptId === next.modelPart?.attemptId &&
        row.modelPart?.ordinal === next.modelPart?.ordinal &&
        row.preview?.stepOrder === next.preview?.stepOrder &&
        row.preview?.ordinal === next.preview?.ordinal &&
        (row.order?.itemIndex ?? 0) === (next.order?.itemIndex ?? 0) &&
        Boolean(row.tool) === Boolean(next.tool) &&
        row.tool?.toolUseId === next.tool?.toolUseId &&
        row.timestamp === next.timestamp &&
        Boolean(row.tool?.call) === Boolean(next.tool?.call) &&
        row.tool?.call?.pending === next.tool?.call?.pending &&
        Boolean(row.tool?.result) === Boolean(next.tool?.result) &&
        row.tool?.result?.isError === next.tool?.result?.isError &&
        row.tool?.result?.settlement === next.tool?.result?.settlement &&
        row.tool?.result?.details?.durationMs === next.tool?.result?.details?.durationMs &&
        row.finalOutput === next.finalOutput &&
        row.finalAnswer === next.finalAnswer &&
        row.sourceCitation === next.sourceCitation &&
        row.citation === next.citation &&
        row.citationAnchor === next.citationAnchor &&
        (!row.sourceCitation || row.citation || row.text === next.text) &&
        row.timing === next.timing &&
        row.recommendations === next.recommendations &&
        row.metadataThrough === next.metadataThrough
      );
    })
  );
}

export function sameProcessActivity(
  left: readonly ProcessActivity[],
  right: readonly ProcessActivity[],
): boolean {
  return (
    left.length === right.length &&
    left.every((activity, index) => {
      const next = right[index];
      return (
        activity.toolUseId === next.toolUseId &&
        activity.turnId === next.turnId &&
        activity.stepId === next.stepId &&
        activity.attemptId === next.attemptId &&
        activity.startSequence === next.startSequence &&
        activity.previewOrder === next.previewOrder
      );
    })
  );
}

function compareRowAddress(left: HistoryRowAddress, right: HistoryRowAddress): number | null {
  if (left.kind !== right.kind) return null;
  if (left.kind === 'live' && right.kind === 'live') {
    return left.sequence - right.sequence || left.itemIndex - right.itemIndex;
  }
  if (left.kind === 'snapshot' && right.kind === 'snapshot') {
    if (
      left.snapshot !== right.snapshot ||
      left.path.length !== right.path.length ||
      left.path.some((id, index) => id !== right.path[index])
    )
      return null;
    return left.sequence - right.sequence || left.itemIndex - right.itemIndex;
  }
  if (left.kind === 'imported' && right.kind === 'imported') {
    if (
      left.snapshot !== right.snapshot ||
      left.path.length !== right.path.length ||
      left.path.some((id, index) => id !== right.path[index])
    )
      return null;
    return left.messageOrdinal - right.messageOrdinal || left.partOrdinal - right.partOrdinal;
  }
  return null;
}

function memberId(member: MemberRef): string {
  if (member.kind === 'activity') return `tool/${member.toolUseId}`;
  return member.toolUseId ? `tool/${member.toolUseId}` : member.rowId;
}

/**
 * Segment source order before any Chat/Trajectory filtering. Rows remain Host
 * references; a live tool preview can own a header but never becomes a message.
 */
export function projectProcessGroups(input: {
  rows: readonly ProcessRow[];
  toolActivity: readonly ProcessActivity[];
  activeTurnId: string | null;
  answerTurnId?: string | null;
  previous?: readonly ProcessEntry[];
  /** The slice ends before another source turn. */
  followed?: boolean;
  /** Only caller-known missing coverage, not gaps between raw event numbers. */
  gapsBefore?: ReadonlySet<string>;
}): ProcessProjection {
  const entries: ProcessEntry[] = [];
  const turns = new Map<string, TurnPresentation>();
  const rowsById = new Map<string, ProcessRow>();
  const toolTiming = new Map<string, ToolRowTiming>();
  const positions: { rowId: string; order: HistoryOrder | undefined }[] = [];
  const canonicalTools = new Set<string>();
  const timingThrough = new Map<string, number | null>();
  const progressed = new Set<string>();
  const lastBoundary = new Map<string, HistoryRowAddress>();
  const turnRecommendations = new Map<string, NonNullable<Row['recommendations']>>();
  const attachedRecommendations = new Set<string>();
  const turn = (turnKey: string) => {
    let value = turns.get(turnKey);
    if (!value) {
      value = {
        turnKey,
        timing: null,
        active: input.activeTurnId === turnKey,
        finalOutputIds: [],
        answerOutputIds: [],
        finalAnswerStarted: false,
        interleavedInput: false,
        worked: false,
      };
      turns.set(turnKey, value);
    }
    return value;
  };

  for (const row of input.rows) {
    const rowId = stableRowId(row);
    if (!rowsById.has(rowId))
      positions.push({
        rowId,
        order: displayOrder(row),
      });
    // A paired result refreshes the original call's seat, not a second row.
    if (!rowsById.has(rowId) || !row.tool?.call || row.tool.result) rowsById.set(rowId, row);
    if (row.tool && row.timestamp != null) {
      if (isSettledToolResultRow(row)) {
        const existing = toolTiming.get(rowId) ?? {};
        if (existing.finishedAt == null || row.timestamp > existing.finishedAt)
          existing.finishedAt = row.timestamp;
        toolTiming.set(rowId, existing);
      } else if (row.role !== 'tool_result') {
        const existing = toolTiming.get(rowId) ?? {};
        if (existing.startedAt == null || row.timestamp < existing.startedAt)
          existing.startedAt = row.timestamp;
        toolTiming.set(rowId, existing);
      }
    }
    if (row.tool && (row.position === undefined || row.position.kind === 'live'))
      canonicalTools.add(row.tool.toolUseId);
    const rowTurn = historyTurnKey(row);
    if (rowTurn === undefined) continue;
    const presentation = turn(rowTurn);
    if (row.position?.kind === 'imported') presentation.imported = true;
    if (row.foldedWork) {
      presentation.foldedWork = row.foldedWork;
      presentation.worked = true;
    }
    if (
      row.role === 'user' &&
      row.recommendations &&
      ((row.recommendations.tools?.length ?? 0) > 0 ||
        (row.recommendations.skills?.length ?? 0) > 0)
    ) {
      const existing = turnRecommendations.get(rowTurn);
      const tools = [...(existing?.tools ?? [])];
      for (const tool of row.recommendations.tools ?? []) {
        if (!tools.includes(tool)) tools.push(tool);
      }
      const skills = [...(existing?.skills ?? [])];
      for (const skill of row.recommendations.skills ?? []) {
        if (!skills.some((item) => item.reference === skill.reference)) skills.push(skill);
      }
      turnRecommendations.set(rowTurn, { tools, skills });
    }
    const through = row.metadataThrough ?? null;
    const previousThrough = timingThrough.get(rowTurn);
    if (row.timing && (through === null || previousThrough == null || through >= previousThrough)) {
      presentation.timing = row.timing;
      timingThrough.set(rowTurn, through);
    }
    if (
      row.finalOutput &&
      row.role === 'assistant' &&
      row.field === 'body' &&
      !presentation.finalOutputIds.includes(rowId)
    )
      presentation.finalOutputIds.push(rowId);
  }
  if (input.activeTurnId) turn(input.activeTurnId);

  const previousMembership = new Map<string, ProcessGroup>();
  const previousStandaloneRecommendations = new Map<string, string>();
  for (const entry of input.previous ?? []) {
    if (entry.kind !== 'process') continue;
    if (entry.members.length === 0 && entry.recommendations) {
      previousStandaloneRecommendations.set(entry.turnKey, entry.key);
    }
    for (const member of entry.members) previousMembership.set(memberId(member), entry);
  }
  const groupKey = (turnKey: string, members: MemberRef[], takesRecommendations: boolean) => {
    const ids = members.map(memberId);
    const offset = ids.findIndex((id) => previousMembership.has(id));
    const previous = offset < 0 ? undefined : previousMembership.get(ids[offset]);
    if (previous?.turnKey === turnKey) {
      const oldIds = previous.members.map(memberId);
      if (
        oldIds.every((id, index) => ids[offset + index] === id) &&
        ids.slice(offset + oldIds.length).every((id) => !previousMembership.has(id))
      )
        return previous.key;
    }
    if (takesRecommendations) {
      const standaloneKey = previousStandaloneRecommendations.get(turnKey);
      if (standaloneKey) return standaloneKey;
    }
    // The first semantic source owns new groups, including a preview-only
    // group's canonical handoff after a temporary history catchup gap. A split
    // retains that owner's state only in the piece containing its first source.
    return JSON.stringify(['process', turnKey, ids[0]]);
  };
  let current:
    | { turnKey: string; members: MemberRef[]; workRowId?: string; first?: string }
    | undefined;
  const flush = (closed: boolean) => {
    if (!current) return;
    const presentation = turn(current.turnKey);
    const { turnKey, members, workRowId, first } = current;
    // A script is shown as the tools it ran, and as itself only when it fails.
    const callers = new Set(
      members.flatMap((member) => {
        const call = member.kind === 'row' ? rowsById.get(member.rowId)!.tool?.call : undefined;
        return call?.origin === 'code_mode' ? call.ancestorToolUseIds : [];
      }),
    );
    const shown = members.filter(
      (member) =>
        !member.toolUseId ||
        !callers.has(member.toolUseId) ||
        (member.kind === 'row' && rowsById.get(member.rowId)!.tool?.result?.isError),
    );
    const recommendations = !attachedRecommendations.has(turnKey)
      ? turnRecommendations.get(turnKey)
      : undefined;
    if (recommendations) attachedRecommendations.add(turnKey);
    entries.push({
      kind: 'process',
      key: groupKey(
        turnKey,
        first
          ? [
              { kind: 'row', rowId: first },
              ...members.filter((member) => memberId(member) !== first),
            ]
          : members,
        Boolean(recommendations),
      ),
      turnKey,
      members,
      workRowId,
      ...(recommendations ? { recommendations } : {}),
      rowIds: shown.flatMap((member) => (member.kind === 'row' ? [member.rowId] : [])),
      toolIds: [
        ...new Set(shown.flatMap((member) => (member.toolUseId ? [member.toolUseId] : []))),
      ],
      closed:
        closed ||
        presentation.imported === true ||
        Boolean(presentation.timing?.finished) ||
        presentation.finalOutputIds.length > 0,
    });
    current = undefined;
  };
  const moveAnswerToWork = (presentation: TurnPresentation) => {
    if (presentation.answerOutputIds.length === 0) return;
    presentation.worked = true;
    presentation.answerOutputIds.length = 0;
    presentation.finalAnswerStarted = false;
  };
  const append = (turnKey: string, member: MemberRef) => {
    if (current?.turnKey !== turnKey) {
      flush(true);
      current = { turnKey, members: [] };
    }
    current!.members.push(member);
    progressed.add(turnKey);
    const presentation = turn(turnKey);
    presentation.worked = true;
    moveAnswerToWork(presentation);
  };
  const activities = input.toolActivity
    .filter((activity) => !canonicalTools.has(activity.toolUseId))
    .toSorted((left, right) => left.startSequence - right.startSequence);
  let nextActivity = 0;
  for (const position of positions) {
    const row = rowsById.get(position.rowId)!;
    while (nextActivity < activities.length) {
      const activity = activities[nextActivity];
      // A preview cut publishes its text parts before pending tool inputs.
      const before =
        activity.previewOrder !== undefined &&
        activity.stepId !== undefined &&
        row.modelPart?.stepId === activity.stepId &&
        row.modelPart?.attemptId === activity.attemptId
          ? false
          : activity.previewOrder !== undefined && row.preview !== undefined
            ? activity.previewOrder < row.preview.stepOrder
            : compareOptionalOrder(
                { path: [activity.startSequence], itemIndex: 0 },
                position.order,
              ) < Number(!row.work);
      if (!before) break;
      nextActivity += 1;
      append(activity.turnId, { kind: 'activity', toolUseId: activity.toolUseId });
    }
    if (input.gapsBefore?.has(position.rowId)) flush(true);
    const rowTurn = historyTurnKey(row);
    if (current && current.turnKey !== rowTurn) flush(true);
    // Imports preserve message roles and parts, but have no native run outcome.
    // Keep their transcript text visible even when thinking or tool steps are closed.
    if (rowTurn && row.position?.kind === 'imported') {
      if (emptyThinking(row)) continue;
      if (row.tool || row.field === 'thinking') {
        append(rowTurn, { kind: 'row', rowId: position.rowId, toolUseId: row.tool?.toolUseId });
      } else {
        flush(true);
        entries.push({ kind: 'message', key: position.rowId, rowId: position.rowId });
        if (row.role === 'assistant' && row.field === 'body' && !row.sourceCitation) {
          const presentation = turn(rowTurn);
          if (!presentation.answerOutputIds.includes(position.rowId)) {
            presentation.answerOutputIds.push(position.rowId);
          }
        }
      }
      continue;
    }
    if (row.work && rowTurn) {
      flush(true);
      current = {
        turnKey: rowTurn,
        members: [],
        workRowId: position.rowId,
        first: row.work.firstToolUseId
          ? memberId({ kind: 'activity', toolUseId: row.work.firstToolUseId })
          : stableRowId({ ...row, work: undefined }),
      };
      progressed.add(rowTurn);
      const presentation = turn(rowTurn);
      presentation.worked = true;
      moveAnswerToWork(presentation);
      continue;
    }
    if (emptyThinking(row)) {
      // An encrypted or not-yet-streamed thought can resume work without a visible row.
      if (rowTurn) {
        moveAnswerToWork(turn(rowTurn));
        progressed.add(rowTurn);
      }
      continue;
    }
    const body = !row.tool && row.role === 'assistant' && row.field === 'body';
    const outside =
      body ||
      (!row.tool && row.role === 'user' && !activityMessage(row.origin)) ||
      row.role === 'failure' ||
      row.role === 'compaction';
    if (!rowTurn || outside) {
      flush(true);
      if (rowTurn && row.position) lastBoundary.set(rowTurn, row.position);
      // A failure the turn recovered from folds away with its work.
      if (row.role === 'failure' && rowTurn) turn(rowTurn).worked = true;
      // A provider that keeps refusing (a rate limit, an overload) fails each retry
      // with the same text; show the run once with its count.
      const last = entries.at(-1);
      const lastRow = last?.kind === 'message' ? rowsById.get(last.rowId) : undefined;
      if (
        row.role === 'failure' &&
        last?.kind === 'message' &&
        lastRow?.role === 'failure' &&
        historyTurnKey(lastRow) === rowTurn &&
        lastRow.text === row.text
      ) {
        last.repeats = (last.repeats ?? 1) + 1;
        continue;
      }
      const message: MessageEntry = { kind: 'message', key: position.rowId, rowId: position.rowId };
      if (rowTurn) {
        const presentation = turn(rowTurn);
        if (row.role === 'user' && progressed.has(rowTurn)) presentation.interleavedInput = true;
        if (body && !row.finalOutput) {
          message.processTurnKey = rowTurn;
          if (rowTurn === input.answerTurnId && !row.timing?.finished) {
            if (row.text) {
              if (row.finalAnswer && !presentation.finalAnswerStarted) {
                moveAnswerToWork(presentation);
                presentation.finalAnswerStarted = true;
              }
              presentation.answerOutputIds.push(position.rowId);
            }
          } else {
            presentation.worked = true;
            moveAnswerToWork(presentation);
          }
        } else moveAnswerToWork(presentation);
        if (body) progressed.add(rowTurn);
      }
      entries.push(message);
    } else {
      // A paired return whose call sits before a message boundary belongs to the call's group.
      const boundary = lastBoundary.get(rowTurn);
      if (
        row.role === 'tool_result' &&
        row.tool?.call?.position &&
        boundary &&
        (compareRowAddress(row.tool.call.position, boundary) ?? 0) < 0
      ) {
        continue;
      }
      append(rowTurn, {
        kind: 'row',
        rowId: position.rowId,
        ...(row.tool ? { toolUseId: row.tool.toolUseId } : {}),
      });
    }
  }
  for (; nextActivity < activities.length; nextActivity++) {
    const activity = activities[nextActivity];
    append(activity.turnId, { kind: 'activity', toolUseId: activity.toolUseId });
  }
  flush(input.followed ?? false);
  for (const [turnKey, recommendations] of turnRecommendations) {
    if (attachedRecommendations.has(turnKey)) continue;
    const insertAfter = entries.findLastIndex(
      (entry) =>
        entry.kind === 'message' &&
        rowsById.get(entry.rowId)?.role === 'user' &&
        historyTurnKey(rowsById.get(entry.rowId)) === turnKey,
    );
    if (insertAfter < 0) continue;
    const presentation = turn(turnKey);
    presentation.worked = true;
    entries.splice(insertAfter + 1, 0, {
      kind: 'process',
      key: JSON.stringify(['process', turnKey, 'recommendations']),
      turnKey,
      members: [],
      rowIds: [],
      toolIds: [],
      recommendations,
      closed: true,
    });
  }
  return { entries, turns, rowsById, toolTiming };
}
