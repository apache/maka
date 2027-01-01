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
  aggregateQuietRunStats,
  groupBakaChatTurns,
  type QuietRunStats,
  type QuietTurnMetric,
} from '../../../workbench/app/bakaQuietRuns.ts';
import { bakaChatHidesRow } from '../../../workbench/app/bakaTranscriptCore.ts';
import { isInternalControlOrigin } from '../../../workbench/app/history.ts';
import type { AgentHistoryChunk, AgentRoomMessage, HistoryRowAddress } from '../bridge';
import type { BakaPublication } from '../screens/chats/bakaTranscript';
import type { HistoryRow } from './chat';

export interface DisplayTurn {
  kind: 'agent';
  key: string;
  role: 'user' | 'assistant';
  first: AgentHistoryChunk;
  timing?: AgentHistoryChunk['timing'];
  activityKey: string;
  activity: HistoryRow[];
  bodies: HistoryRow[];
  failures?: HistoryRow[];
  folded?: AgentHistoryChunk;
  groups: AgentHistoryChunk[];
  quotes?: AgentHistoryChunk['quotes'];
  attachments?: {
    items: NonNullable<AgentHistoryChunk['attachments']>;
    position: HistoryRowAddress;
  };
  baka?: BakaPublication;
  quiet?: QuietRunStats;
  wake?: { index: number; last: boolean; metric: QuietTurnMetric };
  goalObjective?: string;
}

export function isHumanPrompt({ role, first }: DisplayTurn) {
  return role === 'user' && !first.origin && first.offset === 0 && first.field === 'body';
}

export function hasRailPrompts(turns: readonly DisplayTurn[]) {
  let count = 0;
  for (const turn of turns) {
    if (isHumanPrompt(turn) && ++count === 3) return true;
  }
  return false;
}

export type PromptEntry = { key: string; label: string; index: number; at?: number | null };

export function promptReadingRow(
  visible: readonly { key: string; index: number }[],
  selectedKey?: string,
) {
  const selected = selectedKey ? visible.find(({ key }) => key === selectedKey) : undefined;
  return selected?.index ?? visible[0]?.index ?? -1;
}

export function promptAt(entries: readonly PromptEntry[], row: number) {
  let lo = 0;
  let hi = entries.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (entries[mid].index <= row) lo = mid + 1;
    else hi = mid;
  }
  return lo - 1;
}

export function promptEntries(turns: readonly DisplayTurn[], unnamed: string) {
  const entries: PromptEntry[] = [];
  for (const [index, turn] of turns.entries()) {
    const { first, key } = turn;
    if (!isHumanPrompt(turn)) continue;
    const text =
      turn.bodies[0]?.text.trim() ||
      turn.attachments?.items[0]?.name ||
      turn.quotes?.[0]?.text ||
      unnamed;
    entries.push({
      key,
      index,
      at: first.timestamp,
      label: text.slice(0, 240).replace(/\s+/g, ' '),
    });
  }
  return entries;
}

export interface RoomTranscriptRow {
  kind: 'room';
  key: string;
  message: AgentRoomMessage;
}

export function historyTurnKey(chunk: AgentHistoryChunk): string | null {
  const position = chunk.position;
  const id = position.kind === 'imported' ? chunk.importedTurn : chunk.turnId;
  if (id == null) return null;
  return JSON.stringify(
    position.kind === 'live' ? ['live', id] : [position.kind, position.path, position.snapshot, id],
  );
}

export function activityIncludesBodyRow(
  row: Pick<HistoryRow, 'first'>,
  bakaChat: boolean,
): boolean {
  return !bakaChat || row.first.role !== 'user' || !isInternalControlOrigin(row.first.origin);
}

export function groupHistoryTurns(
  rows: readonly HistoryRow[],
  replies?: ReadonlyMap<string, readonly BakaPublication[]>,
  options?: { bakaChat?: boolean },
): DisplayTurn[] {
  const turns: DisplayTurn[] = [];
  let lastTurn: string | null = null;
  let previous: DisplayTurn | undefined;
  function append(row: HistoryRow) {
    const ch = row.first;
    const user = ch.role === 'user' && !ch.work;
    if (user) {
      const origin = row.first.origin;
      const goal = origin?.kind === 'goal' ? origin : null;
      const hiddenInBaka = Boolean(options?.bakaChat && bakaChatHidesRow(ch));
      if (
        !hiddenInBaka &&
        origin?.kind !== 'work_facts_delta' &&
        (goal || row.text || ch.quotes?.length || ch.attachments?.length)
      ) {
        turns.push({
          kind: 'agent',
          key: row.key,
          role: 'user',
          first: ch,
          activityKey: row.key,
          activity: [],
          groups: [],
          bodies: !goal && row.text ? [row] : [],
          quotes: goal ? undefined : ch.quotes,
          goalObjective: goal?.objective,
          attachments:
            !goal && ch.attachments?.length
              ? { items: ch.attachments, position: ch.position }
              : undefined,
        });
      }
      if (!ch.foldedWork) return;
    }

    let target = turns.at(-1);
    const turn = historyTurnKey(ch);
    if (user || target?.role !== 'assistant' || lastTurn !== turn) {
      // A steer splits a turn into segments, but usage belongs to the whole turn.
      if (previous && turn !== null && lastTurn === turn) previous.timing = undefined;
      const key = user ? `${row.key}/folded` : row.key;
      target = {
        kind: 'agent',
        key,
        role: 'assistant',
        first: ch,
        timing: ch.timing,
        activityKey: key,
        activity: [],
        bodies: [],
        groups: [],
      };
      turns.push(target);
      previous = target;
    }
    lastTurn = turn;
    if (ch.foldedWork) target.folded ??= ch;
    if (user) return;
    if (ch.role === 'failure') (target.failures ??= []).push(row);
    else if (ch.work) target.groups.push(ch);
    else if (!ch.tool && ch.field !== 'thinking') {
      if (row.text) target.bodies.push(row);
    } else target.activity.push(row);
    // Use a surviving message as the list key even when older tools are
    // prepended to this group.
    if (target.bodies.length) target.key = target.bodies.at(-1)!.key;
  }

  if (!replies?.size) {
    for (const row of rows) append(row);
    return turns;
  }

  const anchors = new Map<string, HistoryRow>();
  for (let i = rows.length - 1; i >= 0 && anchors.size < replies.size; i--) {
    const { position, turnId } = rows[i].first;
    if (position.kind === 'live' && turnId && !anchors.has(turnId) && replies.has(turnId))
      anchors.set(turnId, rows[i]);
  }
  for (const row of rows) {
    append(row);
    const { turnId } = row.first;
    if (!turnId || anchors.get(turnId) !== row) continue;
    for (const baka of replies.get(turnId)!) {
      const { key } = baka;
      turns.push({
        kind: 'agent',
        role: 'assistant',
        key,
        first: row.first,
        baka,
        activityKey: key,
        activity: [],
        groups: [],
        bodies: [],
      });
    }
  }
  return turns;
}

function replyBody(turn: DisplayTurn) {
  return turn.bodies.findLast((row) => !row.first.sourceCitation) ?? turn.bodies.at(-1);
}

export function detailsKey(turn: DisplayTurn, body: HistoryRow) {
  return body.key === replyBody(turn)?.key ? turn.key : body.key;
}

export function detailsVisible(showAll: boolean, override: string | null, key: string) {
  return showAll !== (override === key);
}

export function messageDetails(row: DisplayTurn, body?: HistoryRow) {
  const last = body?.first ?? replyBody(row)?.first ?? row.first;
  const { replyInfo, model } = last;
  const timing = body ? undefined : row.timing;
  const name =
    replyInfo?.modelId ??
    (model?.kind === 'native' ? (model.reportedModelId ?? model.requestedModelId) : model?.modelId);
  const elapsed =
    replyInfo?.durationMs ??
    (timing?.finished && timing.finished.at >= timing.startedAt
      ? timing.finished.at - timing.startedAt
      : timing?.executorUsage?.durationMs);
  const usage = replyInfo?.usage ?? timing?.modelTokens ?? timing?.executorUsage?.tokens;
  const cache = timing?.promptCache;
  const rate = cache && cache.inputTokens > 0 ? cache.readTokens / cache.inputTokens : null;
  return { timestamp: row.baka ? row.baka.at : last.timestamp, name, elapsed, usage, rate };
}

const attachmentUri = /(?:maka:\/\/(?:session\/[\w-]+|runtime)\/attachments\/|attachment:)[\w-]+/g;
const attachmentLink = new RegExp(String.raw`!?\[([^\[\]\n]*)\]\(${attachmentUri.source}\)`, 'g');

// Only Host-attributed completions use the worker envelope. The body is editable text.
export function workerReceipt(row: HistoryRow) {
  const origin = row.first.origin;
  if (origin?.kind !== 'session_completion') return;
  const result = /<worker_result>\n([\s\S]*?)\n<\/worker_result>/.exec(row.text)?.[1];
  const failure = /<failure_reason>\n([\s\S]*?)\n<\/failure_reason>/.exec(row.text)?.[1];
  const excerpt = (failure ?? result)
    ?.replace(attachmentLink, '$1')
    .replace(attachmentUri, '')
    .trim();
  return { sessionId: origin.sessionId, excerpt: excerpt || undefined };
}

function wakeMetric(turn: DisplayTurn, turnKey: string): QuietTurnMetric | undefined {
  // A folded turn already covers its groups. Never count expanded detail or
  // paired tool returns as additional calls.
  const folded = turn.folded?.foldedWork;
  const counts = folded ?? { thoughts: 0, tools: 0, messages: 0 };
  if (!folded) {
    for (const { work } of turn.groups) {
      counts.thoughts += work!.thoughts;
      counts.tools += work!.tools;
      counts.messages += work!.messages;
    }
    const calls = new Set<string>();
    for (const { first, key } of turn.activity) {
      if (first.tool && (!turn.groups.length || (first.tool.call && first.role !== 'tool_result')))
        calls.add(first.tool.toolUseId || key);
    }
    counts.tools += calls.size;
  }
  if (!counts.tools && !counts.messages) return;
  const timing = turn.timing;
  return {
    turnKey,
    counts,
    elapsedMs: timing?.finished ? timing.finished.at - timing.startedAt : null,
    running: !!timing && !timing.finished,
    outcome: timing?.finished?.outcome ?? null,
  };
}

export function groupBakaActivity(
  turns: readonly DisplayTurn[],
  expanded: ReadonlySet<string>,
  previous: ReadonlySet<string>,
): DisplayTurn[] {
  const wakes = new Map<string, { turn: DisplayTurn; metric: QuietTurnMetric }>();
  const slices = turns.map((turn) => {
    const visible =
      turn.role === 'user' ||
      turn.baka ||
      turn.bodies.length ||
      turn.failures?.length ||
      turn.first.position.kind !== 'live' ||
      !turn.first.turnId;
    // The first row can change when paging into a turn. A steer can also
    // split one live turn into two independently expandable segments.
    const id = historyTurnKey(turn.first);
    const turnKey = id && !wakes.has(id) ? id : turn.key;
    const metric = visible ? undefined : wakeMetric(turn, turnKey);
    if (metric) wakes.set(turnKey, { turn, metric });
    return {
      turnKey,
      // Publications have already been anchored after their work. All visible
      // rows, including a steer within one turn, flush the preceding run.
      leadingVisible: visible ? [turn] : [],
      hasSummary: !!metric,
      foldable: !!metric,
      running: !!metric?.running,
      bodyEntries: [],
      trailingVisible: [],
      hasBakaReply: false,
    };
  });
  const grouped = groupBakaChatTurns({
    turns: slices,
    trailingWorkingPlaceholder: false,
    previousQuietGroupKeys: previous,
    isGroupExpanded: (key) => expanded.has(key),
    isSingleTurnExpanded: () => false,
    isSubTurnExpanded: () => false,
  });
  const rows: DisplayTurn[] = [];
  for (const item of grouped) {
    switch (item.kind) {
      case 'visible':
        rows.push(item.item);
        break;
      case 'summary':
        rows.push(wakes.get(item.turnKey)!.turn);
        break;
      case 'quietSummary': {
        const metrics = item.turnKeys.map((key) => wakes.get(key)!.metric);
        rows.push({
          kind: 'agent',
          role: 'assistant',
          key: item.key,
          activityKey: item.key,
          first: wakes.get(item.turnKeys[0])!.turn.first,
          activity: [],
          groups: [],
          bodies: [],
          quiet: aggregateQuietRunStats({ turns: metrics }),
        });
        break;
      }
      case 'quietTurn': {
        const { turn, metric } = wakes.get(item.turnKey)!;
        rows.push({
          ...turn,
          wake: { index: item.index, last: item.index + 1 === item.total, metric },
        });
        break;
      }
    }
  }
  return rows;
}

export function needsOpeningPage(turns: readonly DisplayTurn[], pagesRead: number) {
  return (
    pagesRead < 4 &&
    !turns.some(
      (turn) => turn.role === 'user' || turn.baka || turn.bodies.length || turn.failures?.length,
    )
  );
}

export function createOpeningPages() {
  let generation: number | undefined;
  let attempts = 0;
  let request: AbortController | undefined;
  return {
    next(connection: number, turns: readonly DisplayTurn[]) {
      if (generation !== connection) {
        generation = connection;
        attempts = 0;
      }
      if (!needsOpeningPage(turns, attempts)) return;
      attempts++;
      request = new AbortController();
      return request.signal;
    },
    preempt() {
      request?.abort();
    },
  };
}
