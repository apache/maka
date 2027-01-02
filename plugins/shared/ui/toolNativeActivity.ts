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

import { currentLocale, tr } from './locale';
import { formatDuration } from '../duration';
import type { ActivityFieldContext, ActivityPresentation } from './toolActivityPresentation';
import { scriptReply } from '../scriptReply';
import { record, toolResult, type ToolSection } from './toolCards';
import {
  buildRecallArguments,
  buildRecallMaterialArguments,
  buildRecallMoreArguments,
  buildRecallResult,
  type RecallLabels,
} from '../recallToolCore';
import {
  formatRuntimeSnapshotSections,
  parseRuntimeSnapshotResult,
  type RuntimeSnapshotSectionLabels,
  type RuntimeSnapshotSummaryLabels,
} from '../runtimeSnapshotCardCore';

export function runtimeSnapshotSummaryLabels(): RuntimeSnapshotSummaryLabels {
  return {
    empty: tr('No active items'),
    needsYou: (count) => tr('runtimeSnapshot.needsYouCount', { count }),
    inProgress: (count) => tr('runtimeSnapshot.inProgressCount', { count }),
    done: (count) => tr('runtimeSnapshot.doneCount', { count }),
    tasks: (count) => tr('runtimeSnapshot.tasksCount', { count }),
    choices: (count) => tr('runtimeSnapshot.choicesCount', { count }),
    automations: (count) => tr('runtimeSnapshot.automationsCount', { count }),
    discovery: (count) => tr('runtimeSnapshot.discoveryCount', { count }),
    activeGoal: tr('runtimeSnapshot.activeGoalCount'),
    todos: (count) => tr('runtimeSnapshot.todosCount', { count }),
  };
}

export function runtimeSnapshotSectionLabels(): RuntimeSnapshotSectionLabels {
  return {
    ...runtimeSnapshotSummaryLabels(),
    sectionTasks: tr('Tasks'),
    sectionChoices: tr('Open choices'),
    sectionAutomations: tr('Automations'),
    sectionDiscovery: tr('Proactive discovery'),
    sectionGoal: tr('Goal'),
    sectionTodos: tr('Checklist'),
    sectionNote: tr('Details'),
    statusBlocked: tr('Run blocked'),
    statusFailed: tr('Failed'),
    statusProposed: tr('Proposed'),
    statusNeedsYou: tr('Needs you'),
    statusInProgress: tr('In progress'),
    statusDone: tr('Done'),
    statusActive: tr('Schedule active'),
    statusPaused: tr('Schedule paused'),
    statusPendingRun: tr('Pending run'),
    statusInvestigating: tr('Discovery investigating'),
    statusDelivering: tr('Delivering'),
    statusStopping: tr('Stopping'),
    statusRecentlyDelivered: tr('Recently delivered'),
    statusRecentlyChecked: tr('Recently checked'),
    goalArmed: tr('Goal ready'),
    goalActive: tr('Goal active'),
    goalPaused: tr('Goal paused'),
    goalBlocked: tr('Goal blocked'),
    goalBudgetReached: tr('Goal budget reached'),
    goalAchieved: tr('Goal achieved'),
    goalCancelled: tr('Goal cancelled'),
    goalOmitted: tr('Active goal omitted under snapshot budget'),
    usageIncomplete: tr('Usage incomplete'),
    multiSelect: tr('Multiple choice'),
    options: (count) => tr('runtimeSnapshot.optionsCount', { count }),
    members: (count) => tr('runtimeSnapshot.membersCount', { count }),
    iterations: (count) => tr('runtimeSnapshot.iterationsCount', { count }),
    tokensUsed: (used, budget) => tr('runtimeSnapshot.tokensUsed', { used, budget }),
    tokensConsumed: (used) => tr('runtimeSnapshot.tokensConsumed', { used }),
    completedTodos: (count) => tr('runtimeSnapshot.completedTodosCount', { count }),
    omitted: (count) => tr('runtimeSnapshot.omittedCount', { count }),
    budgetTruncatedNote: tr('Trimmed to fit snapshot budget'),
    truncatedNote: tr('Showing top priority items'),
    formatDuration,
  };
}

function section(label: string, text: unknown): ToolSection[] {
  return typeof text === 'string' && text.trim() ? [{ label, text }] : [];
}

function textItems(value: unknown, key: string): string[] {
  return Array.isArray(value)
    ? value.flatMap((item) => {
        const text = record(item)?.[key];
        return typeof text === 'string' && text.trim() ? [text] : [];
      })
    : [];
}

function recallLabels(context?: ActivityFieldContext): RecallLabels {
  return {
    searchQuery: tr('Search query'),
    filters: tr('Filters'),
    conversation: tr('Conversation'),
    timeRange: tr('Time range'),
    memoryCursor: tr('Memory cursor'),
    toolHistoryCursor: tr('Tool history cursor'),
    outputOffset: tr('Output offset'),
    limit: tr('Limit'),
    anchorMessage: tr('Anchor message'),
    contextWindow: tr('Context window'),
    attachment: tr('Attachment'),
    lineRange: tr('Line range'),
    searchConversationHistory: tr('Search conversation history'),
    noMatchingPassages: tr('No matching passages'),
    noMatchingMemoriesOrPassages: tr('No matching memories or passages'),
    conversationPassage: tr('Conversation passage'),
    recallUserMessage: tr('Recall user message'),
    agentMessage: tr('Agent message'),
    tool: tr('Tool'),
    pinned: tr('Pinned'),
    someConversationsSkipped: tr('Some conversations could not be searched'),
    moreMemoriesAvailable: tr('More memories available'),
    moreToolHistoryAvailable: tr('More tool history available'),
    matchedMemories: (count) => tr('Matched memories ({count})', { count }),
    expiresDate: (date) => tr('Expires {date}', { date }),
    expiredDate: (date) => tr('Expired ({date})', { date }),
    formatTime: (ms) => scheduledTime(ms),
    sessionTitle: context?.sessionTitle,
  };
}

function historyArguments(value: unknown, context: ActivityFieldContext): ToolSection[] | null {
  return buildRecallArguments(value, recallLabels(context));
}

function recalled(value: unknown, context: boolean): ToolSection[] | null {
  return buildRecallResult(value, context, recallLabels());
}

function goalState(state: unknown): string | null {
  switch (state) {
    case 'armed':
      return tr('Goal ready');
    case 'active':
      return tr('Goal active');
    case 'paused':
      return tr('Goal paused');
    case 'achieved':
      return tr('Goal achieved');
    case 'cancelled':
      return tr('Goal cancelled');
    case 'budget_limited':
      return tr('Goal budget reached');
    case 'blocked':
      return tr('Goal blocked');
    default:
      return null;
  }
}

function goalResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (result?.current === null)
    return [{ label: tr('Goal'), text: tr('No goal in this conversation') }];
  const goal = record(result?.current);
  if (!goal) return null;
  const consumed = record(goal.consumed);
  return [
    ...section(tr('Objective'), goal.objective),
    ...section(tr('Goal state'), goalState(goal.status)),
    ...section(tr('Goal checkpoint'), record(goal.report)?.note ?? goal.note),
    ...(typeof consumed?.known === 'number'
      ? [
          {
            label: tr('Known tokens'),
            text: {
              tokens: consumed.known,
              prefix: typeof consumed.missing === 'number' && consumed.missing > 0 ? '≥' : '',
            },
          },
        ]
      : []),
    ...(typeof goal.tokenBudget === 'number'
      ? [
          { label: tr('Goal token budget'), text: { tokens: goal.tokenBudget } },
          {
            label: tr('Remaining tokens'),
            text:
              typeof goal.remainingTokens === 'number'
                ? { tokens: goal.remainingTokens }
                : tr('Usage incomplete'),
          },
        ]
      : []),
  ];
}

function checklist(items: unknown): ToolSection[] | null {
  if (!Array.isArray(items)) return null;
  if (!items.length) return [{ label: tr('Read checklist'), text: tr('No checklist items') }];
  const groups: Record<'pending' | 'in_progress' | 'completed', string[]> = {
    pending: [],
    in_progress: [],
    completed: [],
  };
  for (const item of items) {
    const task = record(item);
    if (!task || typeof task.content !== 'string') return null;
    if (task.status !== 'pending' && task.status !== 'in_progress' && task.status !== 'completed')
      return null;
    groups[task.status].push(task.content);
  }
  const rows: ToolSection[] = [];
  for (const [label, group] of [
    [tr('Checklist items in progress'), groups.in_progress],
    [tr('Checklist items to do'), groups.pending],
    [tr('Completed'), groups.completed],
  ] as const) {
    if (group.length) rows.push({ label, text: group.map((text) => `• ${text}`).join('\n') });
  }
  return rows;
}

function scheduledTime(value: unknown, timezone?: string): string | null {
  if (typeof value !== 'number') return null;
  const date = new Date(value);
  if (!Number.isFinite(date.getTime())) return null;
  try {
    return date.toLocaleString(currentLocale(), {
      dateStyle: 'medium',
      timeStyle: 'short',
      timeZone: timezone,
    });
  } catch (error) {
    if (!(error instanceof RangeError)) throw error;
    // A rejected tool call can still contain an invalid time zone.
    return null;
  }
}

function formatJsonBlock(value: unknown): string | null {
  try {
    const compact = JSON.stringify(value);
    if (typeof compact !== 'string') return null;
    return compact.length <= 72 ? compact : JSON.stringify(value, null, 2);
  } catch {
    return null;
  }
}

function scheduleStatusLabel(status: unknown): string {
  switch (status) {
    case 'completed':
      return tr('Completed');
    case 'expired':
      return tr('Schedule expired');
    case 'active':
      return tr('Schedule active');
    default:
      return tr('Schedule paused');
  }
}

function formatScheduleExpression(
  schedule: Record<string, unknown> | null | undefined,
  timezone?: string,
): string | null {
  if (!schedule) return null;
  switch (schedule.kind) {
    case 'once': {
      const at = scheduledTime(schedule.runAt, timezone);
      return at ? tr('Once · {time}', { time: at }) : null;
    }
    case 'interval': {
      if (typeof schedule.everySeconds !== 'number') return null;
      const base = tr('Runs every {interval}', {
        interval: formatDuration(schedule.everySeconds * 1000),
      });
      return schedule.cadence === 'after_completion' ? `${base} · ${tr('After completion')}` : base;
    }
    case 'calendar':
      return schedule.recurrence === 'daily'
        ? tr('Daily schedule')
        : schedule.recurrence === 'weekly'
          ? tr('Weekly schedule')
          : schedule.recurrence === 'monthly'
            ? tr('Monthly schedule')
            : null;
    case 'cron':
      return typeof schedule.expression === 'string' && schedule.expression.trim()
        ? `Cron · ${schedule.expression.trim()}`
        : null;
    case 'script': {
      const seconds = typeof schedule.everySeconds === 'number' ? schedule.everySeconds : 60;
      return tr('Script · {interval}', {
        interval: formatDuration(seconds * 1000),
      });
    }
    default:
      return null;
  }
}

function formatScheduleDelivery(
  effect: unknown,
  delivery?: unknown,
  workerTools?: unknown,
): string | null {
  if (typeof effect === 'string') {
    if (effect === 'agent_run') return tr('Start a new conversation');
    if (effect === 'discovery') {
      return workerTools === 'read_only'
        ? `${tr('Proactive discovery')} · ${tr('Read-only')}`
        : tr('Proactive discovery');
    }
    if (effect === 'session') {
      return delivery === 'followup'
        ? `${tr('Run in target conversation')} · ${tr('Wait for the next turn')}`
        : delivery === 'steering'
          ? `${tr('Run in target conversation')} · ${tr('Steer current turn')}`
          : tr('Run in target conversation');
    }
  }
  const obj = record(effect);
  if (obj && typeof obj.kind === 'string') {
    if (obj.kind === 'agent_run') return tr('Start a new conversation');
    if (obj.kind === 'executor_session') return tr('Run in target conversation');
    if (obj.kind === 'session') {
      return `${tr('Run in target conversation')} · ${tr(
        obj.delivery === 'followup' ? 'Wait for the next turn' : 'Steer current turn',
      )}`;
    }
    if (obj.kind === 'discovery') {
      return obj.workerTools === 'read_only'
        ? `${tr('Proactive discovery')} · ${tr('Read-only')}`
        : tr('Proactive discovery');
    }
  }
  if (delivery === 'followup') return tr('Wait for the next turn');
  if (delivery === 'steering') return tr('Steer current turn');
  return null;
}

function scheduleArguments(
  value: unknown,
  { returned }: ActivityFieldContext,
): ToolSection[] | null {
  const request = record(record(value)?.request);
  switch (request?.mode) {
    case 'list':
      return !returned && typeof request.after === 'string' && request.after.trim()
        ? [{ label: tr('Cursor'), text: request.after, style: 'code' }]
        : [];
    case 'get':
    case 'pause':
    case 'resume':
    case 'delete': {
      if (returned) return [];
      const rows: ToolSection[] = [];
      if (typeof request.taskId === 'string' && request.taskId.trim()) {
        rows.push({ label: tr('Task ID'), text: request.taskId, style: 'code' });
      }
      if (typeof request.revision === 'number') {
        rows.push({
          label: tr('Status'),
          text: tr('Revision {rev}', { rev: String(request.revision) }),
        });
      }
      return rows;
    }
    case 'test_script': {
      const rows: ToolSection[] = [];
      if (typeof request.source === 'string' && request.source.trim()) {
        rows.push({
          label: tr('Script condition'),
          text: request.source,
          style: 'code',
          fold: true,
        });
      }
      if (request.state !== undefined && request.state !== null) {
        const formatted = formatJsonBlock(request.state);
        if (formatted) {
          rows.push({
            label: tr('Input state'),
            text: formatted,
            style: 'code',
            fold: true,
          });
        }
      }
      return rows;
    }
    case 'create':
    case 'update': {
      const timezone = typeof request.timezone === 'string' ? request.timezone : undefined;
      const schedule = record(request.schedule);
      const expr = formatScheduleExpression(schedule, timezone);
      const startAt =
        schedule?.kind === 'once'
          ? null
          : scheduledTime(schedule?.startAt ?? schedule?.anchorAt, timezone);
      const scheduleLines: string[] = [];
      const primary = [expr, timezone].filter(Boolean).join(' · ');
      if (primary) scheduleLines.push(primary);
      if (startAt) scheduleLines.push(`${tr('Scheduled start')}: ${startAt}`);
      if (request.misfire === 'latest') {
        scheduleLines.push(`${tr('When a run is missed')}: ${tr('Run latest once')}`);
      } else if (request.misfire === 'skip' && request.mode === 'update') {
        scheduleLines.push(`${tr('When a run is missed')}: ${tr('Skip missed runs')}`);
      }
      if (typeof request.maxFires === 'number') {
        scheduleLines.push(`${tr('Maximum runs')}: ${request.maxFires}`);
      } else if (
        request.mode === 'update' &&
        Object.hasOwn(request, 'maxFires') &&
        request.maxFires === null
      ) {
        scheduleLines.push(`${tr('Maximum runs')}: ${tr('Cleared')}`);
      }
      if (typeof request.expiresAt === 'number') {
        const exp = scheduledTime(request.expiresAt, timezone);
        if (exp) scheduleLines.push(`${tr('Expires on')}: ${exp}`);
      } else if (
        request.mode === 'update' &&
        Object.hasOwn(request, 'expiresAt') &&
        request.expiresAt === null
      ) {
        scheduleLines.push(`${tr('Expires on')}: ${tr('Cleared')}`);
      }

      const delivery = formatScheduleDelivery(
        request.effect,
        request.delivery,
        request.workerTools,
      );
      const rows: ToolSection[] = [];
      if (request.mode === 'update' && !returned && typeof request.taskId === 'string') {
        rows.push({ label: tr('Task ID'), text: request.taskId, style: 'code' });
      }
      rows.push(...section(tr('Task instructions'), request.intentBody));
      if (scheduleLines.length) {
        rows.push({ label: tr('Schedule'), text: scheduleLines.join('\n') });
      }
      if (delivery) rows.push({ label: tr('Delivery'), text: delivery });
      if (typeof schedule?.source === 'string' && schedule.source.trim()) {
        rows.push({
          label: tr('Script condition'),
          text: schedule.source,
          style: 'code',
          fold: true,
        });
      }
      return rows;
    }
    default:
      return null;
  }
}

function scheduledTestScriptResult(result: Record<string, unknown>): ToolSection[] {
  const ok = result.ok === true;
  const triggered = result.triggered === true;
  const duration =
    typeof result.durationMs === 'number'
      ? formatDuration(result.durationMs, 'milliseconds')
      : null;
  const statusText = [
    ok
      ? triggered
        ? tr('Script test matched')
        : tr('Script test not matched')
      : tr('Script reported an error'),
    duration,
  ]
    .filter(Boolean)
    .join(' · ');
  const rows: ToolSection[] = [
    {
      label: tr('Status'),
      text: statusText,
      ...(ok ? (triggered ? { tone: 'added' as const } : {}) : { tone: 'error' as const }),
    },
  ];
  if (typeof result.error === 'string' && result.error.trim()) {
    rows.push({ label: tr('Error'), text: result.error, tone: 'error' });
  }
  rows.push(...section(tr('Summary'), result.summary));
  if (typeof result.dedupeKey === 'string' && result.dedupeKey.trim()) {
    rows.push({ label: tr('Dedupe key'), text: result.dedupeKey, style: 'code' });
  }
  if (result.data !== undefined) {
    const formatted = formatJsonBlock(result.data);
    if (formatted) {
      rows.push({ label: tr('Data'), text: formatted, style: 'code', fold: true });
    }
  }
  if (Object.hasOwn(result, 'state')) {
    if (result.state === null) {
      rows.push({ label: tr('Script state'), text: tr('Cleared') });
    } else {
      const formatted = formatJsonBlock(result.state);
      if (formatted) {
        rows.push({ label: tr('Script state'), text: formatted, style: 'code', fold: true });
      }
    }
  }
  if (typeof result.stdout === 'string' && result.stdout.trim()) {
    rows.push({ label: tr('Stdout'), text: result.stdout, style: 'code', fold: true });
  }
  if (typeof result.stderr === 'string' && result.stderr.trim()) {
    rows.push({
      label: tr('Stderr'),
      text: result.stderr,
      style: 'code',
      tone: 'warning',
      fold: true,
    });
  }
  return rows;
}

function scheduledDetailResult(
  result: Record<string, unknown>,
  task: Record<string, unknown>,
): ToolSection[] {
  const timezone = typeof result.timezone === 'string' ? result.timezone : undefined;
  const schedule = record(task.schedule);
  const investigation = record(result.investigation);
  const phase =
    investigation?.phase === 'investigating'
      ? tr('Discovery investigating')
      : investigation?.phase === 'delivering'
        ? tr('Delivering message')
        : investigation?.phase === 'stopping'
          ? tr('Discovery stopping')
          : null;
  const meta = [
    scheduleStatusLabel(task.status),
    typeof result.revision === 'number'
      ? tr('Revision {rev}', { rev: String(result.revision) })
      : null,
    result.approved === false ? tr('Waiting for approval') : null,
    typeof result.pendingFire === 'string' ? tr('Automation is delivering a message') : null,
    phase,
  ]
    .filter(Boolean)
    .join(' · ');
  const rows: ToolSection[] = [
    {
      label: tr('Task'),
      text: [typeof task.title === 'string' ? task.title : '', meta].filter(Boolean).join('\n'),
    },
  ];

  const scheduleLines: string[] = [];
  const expr = formatScheduleExpression(schedule, timezone);
  const primary = [expr, timezone].filter(Boolean).join(' · ');
  if (primary) scheduleLines.push(primary);
  if (result.misfire === 'latest') {
    scheduleLines.push(`${tr('When a run is missed')}: ${tr('Run latest once')}`);
  }
  const next = scheduledTime(task.nextFireAt, timezone);
  if (next) scheduleLines.push(tr('Schedule next run {time}', { time: next }));
  const last = scheduledTime(task.lastFireAt, timezone);
  if (last) scheduleLines.push(tr('Schedule last run {time}', { time: last }));
  if (typeof task.fireCount === 'number') {
    const runsText =
      typeof task.maxFires === 'number'
        ? `${task.fireCount} / ${task.maxFires}`
        : String(task.fireCount);
    if (task.fireCount > 0 || typeof task.maxFires === 'number') {
      scheduleLines.push(`${tr('Runs')}: ${runsText}`);
    }
  }
  const expires = scheduledTime(task.expiresAt, timezone);
  if (expires) scheduleLines.push(`${tr('Expires on')}: ${expires}`);
  if (scheduleLines.length) {
    rows.push({ label: tr('Schedule'), text: scheduleLines.join('\n') });
  }

  const delivery = formatScheduleDelivery(task.effect);
  if (delivery) rows.push({ label: tr('Delivery'), text: delivery });

  rows.push(...section(tr('Task instructions'), record(task.intent)?.body));

  if (typeof schedule?.source === 'string' && schedule.source.trim()) {
    rows.push({
      label: tr('Script condition'),
      text: schedule.source,
      style: 'code',
      fold: true,
    });
  }

  if (typeof task.lastError === 'string' && task.lastError.trim()) {
    const streak =
      typeof result.consecutiveErrors === 'number' && result.consecutiveErrors > 1
        ? tr('Consecutive errors: {count}', { count: result.consecutiveErrors })
        : null;
    rows.push({
      label: tr('Last error'),
      text: [task.lastError, streak].filter(Boolean).join('\n'),
      tone: 'error',
    });
  }

  if (result.scriptState !== undefined && result.scriptState !== null) {
    const formatted = formatJsonBlock(result.scriptState);
    if (formatted) {
      rows.push({ label: tr('Script state'), text: formatted, style: 'code', fold: true });
    }
  }
  if (typeof result.lastDedupeKey === 'string' && result.lastDedupeKey.trim()) {
    rows.push({ label: tr('Dedupe key'), text: result.lastDedupeKey, style: 'code' });
  }

  if (Array.isArray(task.runs) && task.runs.length > 0) {
    const runLines = task.runs.flatMap((item) => {
      const run = record(item);
      if (!run) return [];
      const at = scheduledTime(run.at, timezone);
      const outcome =
        run.outcome === 'failed'
          ? tr('Run failed')
          : run.outcome === 'blocked'
            ? tr('Run blocked')
            : tr('Run succeeded');
      const msg = typeof run.message === 'string' && run.message.trim() ? run.message.trim() : null;
      return [[at, outcome, msg].filter(Boolean).join(' · ')];
    });
    if (runLines.length) {
      rows.push({ label: tr('Recent runs'), text: runLines.join('\n') });
    }
  }

  return rows;
}

function scheduledResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!result) return null;
  if (typeof result.ok === 'boolean' && typeof result.durationMs === 'number') {
    return scheduledTestScriptResult(result);
  }
  const detailTask = record(result.task);
  if (detailTask && typeof detailTask.id === 'string' && typeof detailTask.title === 'string') {
    return scheduledDetailResult(result, detailTask);
  }
  if (typeof result.taskId === 'string' && typeof result.revision === 'number') {
    const awaitingApproval = result.approved === false;
    const summary = [
      tr('Schedule change saved'),
      awaitingApproval ? tr('Waiting for approval') : null,
      tr('Revision {rev}', { rev: String(result.revision) }),
    ]
      .filter(Boolean)
      .join(' · ');
    return [
      {
        label: tr('Status'),
        text: summary,
        tone: awaitingApproval ? 'warning' : 'added',
      },
      { label: tr('Task ID'), text: result.taskId, style: 'code' },
    ];
  }
  if (!Array.isArray(result.tasks)) return null;
  const tasks: ToolSection[] = [];
  for (const item of result.tasks) {
    const task = record(item);
    if (!task || typeof task.title !== 'string') return null;
    const timezone = typeof task.timezone === 'string' ? task.timezone : undefined;
    const status = [
      scheduleStatusLabel(task.status),
      formatScheduleExpression(record(task.schedule), timezone),
      typeof task.fireCount === 'number' && task.fireCount > 0
        ? `${tr('Runs')}: ${task.fireCount}`
        : null,
      task.approved === false ? tr('Waiting for approval') : null,
    ]
      .filter(Boolean)
      .join(' · ');
    const next = scheduledTime(task.nextFireAt, timezone);
    const note =
      typeof task.lastError === 'string' && task.lastError.trim() ? task.lastError : null;
    tasks.push({
      label: task.title,
      text: [status, next && tr('Schedule next run {time}', { time: next }), note]
        .filter(Boolean)
        .join('\n'),
      ...(note || task.approved === false ? { tone: 'warning' as const } : {}),
    });
  }
  if (typeof result.nextCursor === 'string')
    tasks.push({
      label: tr('List scheduled tasks'),
      text: tr('More scheduled tasks are available'),
    });
  return tasks.length
    ? tasks
    : [{ label: tr('List scheduled tasks'), text: tr('No scheduled tasks') }];
}

function scriptSource(value: unknown): ToolSection[] | null {
  const code = typeof value === 'string' ? value : record(value)?.code;
  return typeof code === 'string'
    ? [{ label: tr('Script source'), text: code, style: 'code' }]
    : null;
}

function scriptResult(value: unknown): ToolSection[] | null {
  const script = scriptReply(value);
  if (!script) return null;
  const state =
    script.state === 'running'
      ? tr('Script still running at capture')
      : script.state === 'interrupted'
        ? tr('Script interrupted')
        : script.failed
          ? tr('Script reported an error')
          : null;
  const rows: ToolSection[] = [];
  if (state) {
    rows.push({
      label: tr('Script source'),
      text: [state, script.diagnostic].filter(Boolean).join('\n'),
      ...(script.state === 'running' ? {} : { tone: 'warning' }),
    });
  }
  if (script.output) rows.push({ label: tr('Output'), text: script.output, style: 'code' });
  if (!rows.length && script.state === 'completed')
    rows.push({ label: tr('Output'), text: tr('Script finished without text output') });
  return rows.length ? rows : null;
}

function bakaResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (typeof result?.count !== 'number') return null;
  return [
    {
      label: tr('Send a message to the user'),
      text:
        result.duplicate === true
          ? tr('Message already sent')
          : tr('tool.sent_messages_count', { count: result.count }),
    },
  ];
}

export type ParsedVideoView = {
  target: string | null;
  fullPath: string | null;
  duration: number | null;
  window: [number, number] | null;
  width: number | null;
  height: number | null;
  frameCount: number | null;
  frameTimestamps: (number | null)[];
  audioStatus: string | null;
  hasMore: boolean;
  backend: string | null;
  hasResult: boolean;
};

export function formatVideoTimecode(seconds: number, precise = false): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '0:00';
  const scale = precise ? 1000 : 10;
  const totalTicks = Math.round(seconds * scale);
  const frac = totalTicks % scale;
  const totalSeconds = Math.floor(totalTicks / scale);
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const secs = totalSeconds % 60;
  const base =
    hours > 0
      ? `${hours}:${String(minutes).padStart(2, '0')}:${String(secs).padStart(2, '0')}`
      : `${minutes}:${String(secs).padStart(2, '0')}`;
  if (frac === 0) return base;
  const fracStr = precise ? String(frac).padStart(3, '0').replace(/0+$/, '') : String(frac);
  return `${base}.${fracStr}`;
}

function videoBasename(raw: string): string {
  const trimmed = raw.trim();
  const slash = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'));
  return slash >= 0 && slash < trimmed.length - 1 ? trimmed.slice(slash + 1) : trimmed;
}

export function unwrapVideoViewResult(value: unknown): Record<string, unknown> | null {
  const direct = record(value);
  if (direct) return direct;
  if (!Array.isArray(value) || value.length === 0) return null;
  const first = record(value[0]);
  if (first?.kind !== 'text' || typeof first.text !== 'string') return null;
  const trimmed = first.text.trim();
  if (!trimmed.startsWith('{')) return null;
  try {
    return record(JSON.parse(trimmed)) ?? null;
  } catch {
    return null;
  }
}

export function parseVideoView(argsValue: unknown, resultValue: unknown): ParsedVideoView {
  const args = record(argsValue);
  const res = unwrapVideoViewResult(resultValue);
  const fullPath = typeof args?.path === 'string' && args.path.trim() ? args.path.trim() : null;
  const fileName =
    typeof res?.file_name === 'string' && res.file_name.trim() ? res.file_name.trim() : null;
  const target = fileName ?? (fullPath ? videoBasename(fullPath) : null);

  const duration =
    typeof res?.duration_seconds === 'number' &&
    Number.isFinite(res.duration_seconds) &&
    res.duration_seconds > 0
      ? res.duration_seconds
      : null;

  const rawWin = Array.isArray(res?.window_seconds) ? res.window_seconds : null;
  const window: [number, number] | null =
    rawWin &&
    rawWin.length === 2 &&
    typeof rawWin[0] === 'number' &&
    typeof rawWin[1] === 'number' &&
    Number.isFinite(rawWin[0]) &&
    Number.isFinite(rawWin[1])
      ? [rawWin[0], rawWin[1]]
      : null;

  const width =
    typeof res?.width === 'number' && Number.isFinite(res.width) && res.width > 0
      ? res.width
      : null;
  const height =
    typeof res?.height === 'number' && Number.isFinite(res.height) && res.height > 0
      ? res.height
      : null;
  const frameCount =
    typeof res?.frame_count === 'number' && Number.isFinite(res.frame_count)
      ? res.frame_count
      : null;
  const frameTimestamps: (number | null)[] = Array.isArray(res?.frame_timestamps)
    ? res.frame_timestamps.map((v) =>
        typeof v === 'number' && Number.isFinite(v) && v >= 0 ? v : null,
      )
    : [];
  const audioStatus = typeof res?.audio_status === 'string' ? res.audio_status : null;
  const hasMore = typeof res?.next_cursor === 'string' && res.next_cursor.length > 0;
  const backend = typeof res?.backend === 'string' ? res.backend : null;

  return {
    target,
    fullPath,
    duration,
    window,
    width,
    height,
    frameCount,
    frameTimestamps,
    audioStatus,
    hasMore,
    backend,
    hasResult: res !== null,
  };
}

export const nativeToolPresentations: Record<string, ActivityPresentation> = {
  'maka.agent.Builtin@1/VideoView': {
    title: () => tr('Inspect video'),
    icon: 'video',
    arguments: (value) => {
      const input = record(value);
      if (!input) return null;
      const start =
        typeof input.start === 'number' && Number.isFinite(input.start) ? input.start : null;
      const end = typeof input.end === 'number' && Number.isFinite(input.end) ? input.end : null;
      const windowText =
        start !== null || end !== null
          ? `${formatVideoTimecode(start ?? 0)} – ${end !== null ? formatVideoTimecode(end) : '…'}`
          : null;
      return [...section(tr('Video'), input.path), ...section(tr('Window'), windowText)];
    },
    result: (value) => {
      const info = parseVideoView(null, value);
      if (!info.hasResult) return null;
      const windowText = info.window
        ? `${formatVideoTimecode(info.window[0])} – ${formatVideoTimecode(info.window[1])}${
            info.duration ? ` / ${formatVideoTimecode(info.duration)}` : ''
          }${info.hasMore ? ' →' : ''}`
        : null;
      const dims = info.width && info.height ? `${info.width}×${info.height}` : null;
      const frames =
        info.frameCount !== null && info.frameCount > 0
          ? tr('{count} frames', { count: info.frameCount })
          : null;
      const durationOnly =
        !info.window && info.duration ? formatVideoTimecode(info.duration) : null;
      const audio = info.audioStatus === 'present' ? tr('Audio') : null;
      const summary = [dims, durationOnly, frames, audio].filter(Boolean).join(' · ');
      const sections = [
        ...section(tr('Window'), windowText),
        ...section(frames ? tr('Frames') : tr('Video'), summary || null),
      ];
      return sections.length > 0 ? sections : null;
    },
  },
  'maka.agent.Builtin@1/GenerateImage': {
    title: () => tr('Generate image'),
    icon: 'image',
    arguments: (value) => {
      const input = record(value);
      if (!input) return null;
      return [
        ...section(tr('Prompt'), input.prompt),
        ...section(tr('Aspect ratio'), input.aspect_ratio),
        ...section(tr('Saved to'), input.output_path),
      ];
    },
    result: (value) => {
      const result = record(value);
      if (result) {
        const model =
          typeof result.displayName === 'string' && typeof result.connection === 'string'
            ? `${result.displayName} · ${result.connection}`
            : result.model;
        const dims =
          typeof result.width === 'number' && typeof result.height === 'number'
            ? `${result.width}×${result.height}`
            : null;
        return [
          ...section(tr('Model'), dims && typeof model === 'string' ? `${model} (${dims})` : model),
          ...section(tr('Saved to'), result.savedPath),
          ...section(tr('Revised prompt'), result.revisedPrompt),
        ];
      }
      if (Array.isArray(value)) {
        const text = value
          .map((item) => record(item))
          .filter((item) => item?.kind === 'text' && typeof item.text === 'string')
          .map((item) => String(item!.text))
          .join('\n');
        return text ? [{ label: tr('Output'), text }] : [];
      }
      return null;
    },
  },
  'maka.agent.Builtin@1/CompactContext': {
    title: () => tr('Compact context'),
    icon: 'compaction',
    arguments: (value) => {
      const input = record(value);
      return [
        ...section(tr('Keep in context'), input?.prompt),
        ...section(tr('Continue with model'), record(input?.resumeModel)?.modelId),
      ];
    },
  },
  'maka.agent.Builtin@1/Recall': {
    title: () => tr('Search conversation history'),
    icon: 'search',
    arguments: historyArguments,
    result: (value) => recalled(value, false),
  },
  'maka.agent.Builtin@1/RecallMore': {
    title: () => tr('Read surrounding messages'),
    icon: 'file',
    arguments: (value, context) =>
      buildRecallMoreArguments(value, context.returned, recallLabels(context)),
    result: (value) => recalled(value, true),
  },
  'maka.agent.Builtin@1/RecallMaterial': {
    title: () => tr('Read historical attachment'),
    icon: 'paperclip',
    arguments: (value, context) =>
      buildRecallMaterialArguments(value, context.returned, recallLabels(context)),
    result: (value) => toolResult('read', { kind: 'completed', value }),
  },
  'maka.agent.Builtin@1/CreateGoal': {
    title: () => tr('Create goal'),
    icon: 'goal',
    arguments: (value, { returned }) => {
      if (returned) return [];
      const input = record(value);
      if (!input) return null;
      return [
        ...section(tr('Objective'), input.objective),
        ...(typeof input.token_budget === 'number'
          ? [{ label: tr('Goal token budget'), text: { tokens: input.token_budget } }]
          : []),
      ];
    },
    result: goalResult,
  },
  'maka.agent.Builtin@1/GetGoal': {
    title: () => tr('Read goal'),
    icon: 'goal',
    result: goalResult,
  },
  'maka.agent.Builtin@1/GoalStatus': {
    title: () => tr('Update goal status'),
    icon: 'goal',
    arguments: (value, { returned }) =>
      returned ? [] : section(tr('Goal checkpoint'), record(value)?.note),
    result: goalResult,
  },
  'maka.agent.Builtin@1/todo_read': {
    title: () => tr('Read checklist'),
    icon: 'clipboard',
    result: (value) => checklist(record(value)?.items),
  },
  'maka.agent.Builtin@1/todo_write': {
    title: () => tr('Update checklist'),
    icon: 'clipboard',
    arguments: (value, { returned }) => (returned ? [] : checklist(record(value)?.todos)),
    result: (value) => checklist(record(value)?.items),
  },
  'maka.agent.Builtin@1/ScheduledTask': {
    title: () => tr('Manage scheduled tasks'),
    icon: 'activity',
    arguments: scheduleArguments,
    result: scheduledResult,
  },
  'maka.agent.Builtin@1/GetRuntimeSnapshot': {
    title: () => tr('Check runtime snapshot'),
    icon: 'inspector',
    result: (value) => {
      const snapshot = parseRuntimeSnapshotResult(value);
      return snapshot
        ? formatRuntimeSnapshotSections(snapshot, runtimeSnapshotSectionLabels())
        : null;
    },
  },
  'maka.agent.Builtin@1/GroupWork': {
    title: () => tr('Group tasks'),
    icon: 'inspector',
    arguments: (value, { sessionTitle }) => {
      const input = record(value);
      if (!input) return null;
      const members = Array.isArray(input.memberSessionIds)
        ? input.memberSessionIds.map((id) => sessionTitle?.(id) ?? id)
        : [];
      return [
        ...section(tr('Title'), input.title),
        ...section(tr('Conversations'), members.join('\n')),
        ...section(
          tr('Linked choices'),
          Array.isArray(input.choiceIds) ? input.choiceIds.join('\n') : '',
        ),
        ...(input.blocked
          ? [{ label: tr('Status'), text: tr('Waiting on you'), tone: 'warning' as const }]
          : []),
      ];
    },
  },
  'maka.agent.Builtin@1/SendUser': {
    title: () => tr('Send a message to the user'),
    icon: 'inbox',
    arguments: (value) =>
      section(
        tr('Send a message to the user'),
        textItems(record(value)?.messages, 'text').join('\n\n'),
      ),
    result: bakaResult,
  },
  'maka.agent.Builtin@1/sleep': {
    title: () => tr('Wait for a new event'),
    icon: 'activity',
    result: (value) =>
      record(value)?.sleeping === true
        ? [
            {
              label: tr('Wait for a new event'),
              text: tr('Waiting for a message or background result'),
            },
          ]
        : null,
  },
  'maka.agent.Builtin@1/exec': {
    title: () => tr('Run script'),
    icon: 'code',
    arguments: scriptSource,
    result: scriptResult,
  },
  'maka.agent.Builtin@1/wait': {
    title: () => tr('Wait for script'),
    icon: 'code',
    result: scriptResult,
  },
  'maka.agent.Builtin@1/tool_search': {
    title: () => tr('Find tools'),
    icon: 'search',
    arguments: (value) => section(tr('Search query'), record(value)?.query),
    result: (value) => {
      const activated = record(value)?.activated;
      if (!Array.isArray(activated)) return null;
      return [
        {
          label: tr('Find tools'),
          text:
            activated.length > 0
              ? tr('tool.tools_made_available_count', { count: activated.length })
              : tr('No additional tools found'),
        },
      ];
    },
  },
};
