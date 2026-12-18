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
import { formatDuration } from './duration';
import type { ActivityPresentation } from './toolActivityPresentation';
import { scriptReply } from './scriptReply';
import { record, toolResult, type ToolSection } from './toolCards';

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

function historyArguments(value: unknown): ToolSection[] | null {
  const terms = record(value)?.terms;
  return Array.isArray(terms)
    ? section(tr('Search query'), terms.filter((term) => typeof term === 'string').join(', '))
    : null;
}

function recalled(value: unknown, context: boolean): ToolSection[] | null {
  const result = record(value);
  if (!Array.isArray(result?.passages)) return null;
  const rows: ToolSection[] = [];
  if (!result.passages.length)
    rows.push({ label: tr('Search conversation history'), text: tr('No matching passages') });
  for (const item of result.passages) {
    const passage = record(item);
    if (!Array.isArray(passage?.messages)) continue;
    const messages = passage.messages.map(record);
    const matched = messages.find((message) => message?.is_anchor === true);
    const title =
      typeof passage.session_title === 'string' && passage.session_title.trim()
        ? passage.session_title
        : tr('Conversation passage');
    if (!context) {
      rows.push({ label: title, text: typeof matched?.text === 'string' ? matched.text : '' });
      continue;
    }
    for (const message of messages) {
      const label =
        message?.is_anchor === true
          ? title
          : message?.role === 'user'
            ? tr('Recall user message')
            : message?.role === 'assistant'
              ? tr('Agent message')
              : tr('Tool');
      rows.push(...section(label, message?.text));
    }
  }
  if (result.searched_every_session === false) {
    const reason = Array.isArray(result.gaps)
      ? result.gaps.filter((gap) => typeof gap === 'string').join('\n')
      : '';
    rows.push({
      label: tr('Search conversation history'),
      text: [tr('Some conversations could not be searched'), reason].filter(Boolean).join('\n'),
      tone: 'warning',
    });
  }
  return rows;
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

function scheduleArguments(value: unknown): ToolSection[] | null {
  const request = record(record(value)?.request);
  switch (request?.mode) {
    case 'list':
    case 'get':
    case 'pause':
    case 'resume':
    case 'delete':
      return [];
    case 'test_script':
      return section(tr('Script condition'), request.source);
    case 'create':
    case 'update': {
      const timezone = typeof request.timezone === 'string' ? request.timezone : undefined;
      const schedule = record(request.schedule);
      const time = scheduledTime(
        schedule?.runAt ?? schedule?.startAt ?? schedule?.anchorAt,
        timezone,
      );
      const recurrence =
        schedule?.recurrence === 'daily'
          ? tr('Daily schedule')
          : schedule?.recurrence === 'weekly'
            ? tr('Weekly schedule')
            : schedule?.recurrence === 'monthly'
              ? tr('Monthly schedule')
              : null;
      return [
        ...section(tr('Task instructions'), request.intentBody),
        ...section(tr('Scheduled start'), time),
        ...section(tr('Schedule time zone'), timezone),
        ...(typeof schedule?.everySeconds === 'number'
          ? [
              {
                label: tr('Schedule frequency'),
                text: tr('Runs every {interval}', {
                  interval: formatDuration(schedule.everySeconds * 1000),
                }),
              },
            ]
          : section(tr('Schedule frequency'), recurrence)),
        ...section(tr('Cron expression'), schedule?.expression),
        ...section(tr('Script condition'), schedule?.source),
      ];
    }
    default:
      return null;
  }
}

function scheduledResult(value: unknown): ToolSection[] | null {
  const result = record(value);
  if (!result) return null;
  if (typeof result.taskId === 'string' && typeof result.revision === 'number')
    return [{ label: tr('Manage scheduled tasks'), text: tr('Schedule change saved') }];
  if (!Array.isArray(result.tasks)) return null;
  const tasks: ToolSection[] = [];
  for (const item of result.tasks) {
    const task = record(item);
    if (!task || typeof task.title !== 'string') return null;
    const status =
      task.status === 'completed'
        ? tr('Completed')
        : task.status === 'expired'
          ? tr('Schedule expired')
          : task.status === 'active'
            ? tr('Schedule active')
            : tr('Schedule paused');
    const next = scheduledTime(task.nextFireAt);
    const note = typeof task.lastError === 'string' ? task.lastError : null;
    tasks.push({
      label: task.title,
      text: [status, next && tr('Schedule next run {time}', { time: next }), note]
        .filter(Boolean)
        .join('\n'),
      ...(note ? { tone: 'warning' } : {}),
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

function botResult(value: unknown): ToolSection[] | null {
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
    result: (value) => recalled(value, true),
  },
  'maka.agent.Builtin@1/RecallMaterial': {
    title: () => tr('Read historical attachment'),
    icon: 'paperclip',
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
  'maka.agent.Builtin@1/SendUser': {
    title: () => tr('Send a message to the user'),
    icon: 'inbox',
    arguments: (value) =>
      section(
        tr('Send a message to the user'),
        textItems(record(value)?.messages, 'text').join('\n\n'),
      ),
    result: botResult,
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
