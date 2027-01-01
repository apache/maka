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

import { isInternalControlOrigin } from '../../../../workbench/app/history.ts';
import { thinkingSummary } from '../../../../workbench/app/thinkingSummary.ts';
import type { AgentObservation } from '../../bridge';
import type { MessageKey } from '../../locale';
import type { HistoryRow } from '../../state/chat';
import type { DisplayTurn } from '../../state/historyTurns';
import type { LivePreviewSnapshot } from '../../streaming';

const actions = new Map<string, MessageKey>([
  ['Read', 'Read file'],
  ['NoteSearch', 'Search notes'],
  ['NoteRead', 'Read note'],
  ['NotePatch', 'Write note'],
  ['CreateGoal', 'Create goal'],
  ['GetGoal', 'Read goal'],
  ['GoalStatus', 'Update goal status'],
  ['Skill', 'Read skill'],
  ['SkillSearch', 'Search skills'],
  ['ModelList', 'Find available models'],
  ['AgentRole', 'Manage agent roles'],
  ['Write', 'Write file'],
  ['Edit', 'Edit file'],
  ['ApplyPatch', 'Patch file'],
  ['Glob', 'Find files'],
  ['Grep', 'Search files'],
  ['WebFetch', 'Read web page'],
  ['WebSearch', 'Search the web'],
  ['Shell', 'Run command'],
  ['ProcessRead', 'Read process output'],
  ['ProcessInput', 'Send process input'],
  ['ProcessStop', 'Stop process'],
  ['exec', 'Run script'],
  ['wait', 'Wait for script'],
  ['tool_search', 'Find tools'],
  ['Recall', 'Search conversation history'],
  ['RecallMore', 'Read surrounding messages'],
  ['RecallMaterial', 'Read historical attachment'],
  ['SessionList', 'Find conversations'],
  ['SessionRead', 'Inspect conversation'],
  ['SessionCreate', 'Create conversation'],
  ['GetRuntimeSnapshot', 'Check runtime snapshot'],
  ['GroupWork', 'Group tasks'],
  ['SessionSend', 'Send message to agent'],
  ['SessionStop', 'Stop conversation run'],
  ['SessionManage', 'Manage conversation'],
  ['SessionRespond', 'Respond to a request'],
  ['todo_read', 'Read checklist'],
  ['todo_write', 'Update checklist'],
  ['ScheduledTask', 'Manage scheduled tasks'],
  ['SendUser', 'Send a message to the user'],
  ['sleep', 'Wait for a new event'],
]);

type Run = Pick<NonNullable<AgentObservation['run']>, 'runId' | 'state' | 'recovery'>;

export function actionLabel(name: string): MessageKey {
  return actions.get(name) ?? 'Running tool';
}

export function isPriorityWorkStatus(status: MessageKey) {
  return (
    status === 'Waiting for your response' ||
    status === 'Waiting to retry' ||
    status === 'Stopping reply…'
  );
}

export function currentRunningAction(status: MessageKey, preview: LivePreviewSnapshot) {
  return isPriorityWorkStatus(status) ? undefined : runningAction(preview);
}

export function runningAction(preview: LivePreviewSnapshot) {
  const tool = preview.tools.findLast((tool) => tool.running);
  if (tool) return tool.name === 'Shell' ? 'Running a command' : actionLabel(tool.name);
}

export function liveActivitySegment(
  turns: readonly DisplayTurn[],
  run: { runId: string; turnId: string },
) {
  return JSON.stringify([
    run.runId,
    run.turnId,
    turns.findLast((turn) => turn.role === 'user')?.key,
  ]);
}

export function liveHistoryTurn(
  turns: readonly DisplayTurn[],
  run: { runId: string; turnId: string } | null | undefined,
) {
  const turn = turns.at(-1);
  if (
    run &&
    turn?.role === 'assistant' &&
    turn.first.position.kind === 'live' &&
    turn.first.runId === run.runId &&
    turn.first.turnId === run.turnId &&
    (turn.folded || turn.groups.length || turn.activity.length)
  )
    return turn;
}

export function liveStartedAt(
  rows: readonly HistoryRow[],
  run: { runId: string; turnId: string } | null | undefined,
) {
  if (!run) return;
  const row = rows.findLast(
    ({ first }) =>
      first.position.kind === 'live' &&
      first.runId === run.runId &&
      first.turnId === run.turnId &&
      first.timing,
  );
  if (row?.first.timing && !row.first.timing.finished) return row.first.timing.startedAt;
}

export function currentThinkingSummary(
  status: MessageKey,
  preview: LivePreviewSnapshot,
  runId: string | undefined,
  rows: readonly HistoryRow[],
) {
  if (!runId) return '';
  if (
    status !== 'Thinking…' &&
    status !== 'Working…' &&
    status !== 'Preparing tool' &&
    status !== runningAction(preview)
  )
    return '';
  const live = preview.runId === runId ? thinkingSummary(preview.thinking) : '';
  if (live) return live;
  const group = rows.findLast(
    ({ first }) => first.position.kind === 'live' && first.runId === runId && first.work,
  );
  return thinkingSummary(group?.first.work?.lastThought?.text ?? '');
}

export function currentWorkStatus(
  run: Run,
  preview: LivePreviewSnapshot,
  waiting: boolean,
): MessageKey {
  if (waiting || run.state === 'waiting_for_user') return 'Waiting for your response';
  if (run.recovery) return 'Waiting to retry';
  if (run.state === 'admitted') return 'Preparing…';
  if (run.runId !== preview.runId) return 'Working…';
  const action = runningAction(preview);
  if (action) return action;
  if (preview.tools.length) return 'Preparing tool';
  if (preview.body.trim()) return 'Generating answer…';
  if (preview.thinking.trim()) return 'Thinking…';
  return 'Working…';
}

export function bakaLiveSteps(preview: LivePreviewSnapshot, tr: (key: MessageKey) => string) {
  return preview.tools.map((tool) => ({
    kind: 'tool' as const,
    key: tool.toolUseId,
    label: tr(tool.running ? actionLabel(tool.name) : 'Preparing tool'),
    isError: false,
  }));
}

export function bakaHistorySteps(rows: readonly HistoryRow[], tr: (key: MessageKey) => string) {
  type Step =
    | { kind: 'tool'; key: string; label: string; isError: boolean }
    | { kind: 'body'; key: string; row: HistoryRow; projected: false };
  const steps = new Map<string, Step>();
  for (const row of rows) {
    const tool = row.first.tool;
    if (!tool) {
      if (
        row.first.field === 'body' &&
        row.first.role === 'user' &&
        row.first.origin &&
        !isInternalControlOrigin(row.first.origin)
      ) {
        const key = 'body:' + row.key;
        steps.set(key, { kind: 'body', key, row, projected: false });
      }
      continue;
    }
    const key = 'tool:' + (tool.toolUseId || row.key);
    const step = steps.get(key);
    const title =
      tool.call?.presentation === 'maka.agent.Builtin@1/GroupWork'
        ? tool.call.title?.fallback
        : undefined;
    const previous = step?.kind === 'tool' ? step : undefined;
    steps.set(key, {
      kind: 'tool',
      key,
      label: tool.call
        ? (title ?? tr(actions.get(tool.call.name) ?? 'Tool call'))
        : (previous?.label ?? tr('Tool call')),
      isError: !!(previous?.isError || tool.result?.isError),
    });
  }
  return [...steps.values()];
}
