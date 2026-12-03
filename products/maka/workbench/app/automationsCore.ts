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
  AgentScheduledDetail,
  AgentScheduledEffect,
  AgentScheduledInput,
  AgentScheduledSummary,
  AgentSession,
  AutomationDelivery,
  IntervalCadence,
  Misfire,
  Recurrence,
  Schedule,
  Status,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
function toModelSelection(
  backend: Extract<NonNullable<AgentSession['backend']>, { kind: 'model' }>,
) {
  const { connectionId, modelId, serviceTier } = backend;
  return serviceTier ? { connectionId, modelId, serviceTier } : { connectionId, modelId };
}

export type AutomationTab = 'active' | 'finished' | 'all';
export type TriggerKind = 'once' | 'repeat' | 'cron' | 'script';
export type RepeatKind = 'interval' | 'daily' | 'weekly' | 'monthly';
export type IntervalUnit = 'seconds' | 'minutes' | 'hours' | 'days';
export type DeliveryMode = 'same_session' | 'new_session';

export interface WallClock {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  /** ISO weekday: 1 = Monday .. 7 = Sunday. */
  weekday: number;
}

export interface EditorDraft {
  title: string;
  intentBody: string;
  sessionId: string | null;
  deliveryMode: DeliveryMode;
  busyBehavior: AutomationDelivery;
  triggerKind: TriggerKind;
  repeatKind: RepeatKind;
  onceDate: string;
  onceTime: string;
  repeatTime: string;
  repeatWeekday: number;
  repeatDayOfMonth: number;
  intervalAmount: string;
  intervalUnit: IntervalUnit;
  intervalCadence: IntervalCadence;
  cronExpression: string;
  scriptSource: string;
  scriptIntervalAmount: string;
  scriptIntervalUnit: IntervalUnit;
  timezone: string;
  misfire: Misfire;
  maxFires: string;
  expiresDate: string;
  expiresTime: string;
}

export type DraftFieldErrorKey =
  | 'intentBody'
  | 'sessionId'
  | 'onceDate'
  | 'onceTime'
  | 'repeatTime'
  | 'repeatDayOfMonth'
  | 'intervalAmount'
  | 'cronExpression'
  | 'scriptSource'
  | 'scriptIntervalAmount'
  | 'timezone'
  | 'maxFires'
  | 'expiresDate';

export type DraftValidationError =
  | 'Automation message required'
  | 'Choose a target conversation'
  | 'Enter a valid date'
  | 'Enter a valid time'
  | 'Automation time must be in the future'
  | 'Enter a day between 1 and 31'
  | 'Enter a positive interval'
  | 'Interval is too large'
  | 'Enter a cron expression'
  | 'Enter a script condition'
  | 'Enter a valid time zone'
  | 'Enter a positive fire limit'
  | 'Expiry time must be in the future';

export type DraftErrors = Partial<Record<DraftFieldErrorKey, DraftValidationError>>;

export const MAX_INTERVAL_SECONDS = 0xffffffff;

const UNIT_SECONDS: Record<IntervalUnit, number> = {
  seconds: 1,
  minutes: 60,
  hours: 3600,
  days: 86400,
};

const WEEKDAY_INDEX: Record<string, number> = {
  Mon: 1,
  Tue: 2,
  Wed: 3,
  Thu: 4,
  Fri: 5,
  Sat: 6,
  Sun: 7,
};

const FALLBACK_TIME_ZONES = [
  'UTC',
  'Asia/Shanghai',
  'Asia/Tokyo',
  'Asia/Seoul',
  'Asia/Singapore',
  'Asia/Hong_Kong',
  'Asia/Taipei',
  'Asia/Kolkata',
  'Europe/London',
  'Europe/Berlin',
  'Europe/Paris',
  'America/New_York',
  'America/Chicago',
  'America/Denver',
  'America/Los_Angeles',
  'Australia/Sydney',
] as const;

export function localTimeZone(): string {
  try {
    return new Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

let cachedTimeZones: readonly string[] | null = null;
export function supportedTimeZones(): readonly string[] {
  if (cachedTimeZones) return cachedTimeZones;
  try {
    const intl = Intl as typeof Intl & { supportedValuesOf?: (key: string) => string[] };
    const values = intl.supportedValuesOf?.('timeZone');
    if (values && values.length > 0) {
      cachedTimeZones = values.includes('UTC') ? values : ['UTC', ...values];
      return cachedTimeZones;
    }
  } catch {
    // Fall back to curated zones below.
  }
  cachedTimeZones = [...FALLBACK_TIME_ZONES];
  return cachedTimeZones;
}

export function isValidTimeZone(timeZone: string): boolean {
  const trimmed = timeZone.trim();
  if (!trimmed) return false;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: trimmed });
    return true;
  } catch {
    return false;
  }
}

export function msToWallClock(ms: number, timeZone: string): WallClock {
  const zone = isValidTimeZone(timeZone) ? timeZone : 'UTC';
  const parts = new Intl.DateTimeFormat('en-US', {
    timeZone: zone,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    weekday: 'short',
    hourCycle: 'h23',
  }).formatToParts(new Date(ms));
  const get = (type: string) => parts.find((part) => part.type === type)?.value ?? '';
  const hourRaw = Number(get('hour'));
  return {
    year: Number(get('year')),
    month: Number(get('month')),
    day: Number(get('day')),
    hour: hourRaw === 24 ? 0 : hourRaw,
    minute: Number(get('minute')),
    weekday: WEEKDAY_INDEX[get('weekday')] ?? 1,
  };
}

export function pad2(value: number): string {
  return String(value).padStart(2, '0');
}

export function formatDateValue(clock: Pick<WallClock, 'year' | 'month' | 'day'>): string {
  return `${String(clock.year).padStart(4, '0')}-${pad2(clock.month)}-${pad2(clock.day)}`;
}

export function formatTimeValue(clock: Pick<WallClock, 'hour' | 'minute'>): string {
  return `${pad2(clock.hour)}:${pad2(clock.minute)}`;
}

export function parseDateInput(raw: string): { year: number; month: number; day: number } | null {
  const match = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(raw.trim());
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  const probe = new Date(Date.UTC(year, month - 1, day));
  if (
    probe.getUTCFullYear() !== year ||
    probe.getUTCMonth() + 1 !== month ||
    probe.getUTCDate() !== day
  ) {
    return null;
  }
  return { year, month, day };
}

export function parseTimeInput(raw: string): { hour: number; minute: number } | null {
  const match = /^(\d{1,2}):(\d{2})$/.exec(raw.trim());
  if (!match) return null;
  const hour = Number(match[1]);
  const minute = Number(match[2]);
  if (hour < 0 || hour > 23 || minute < 0 || minute > 59) return null;
  return { hour, minute };
}

/**
 * Convert a wall-clock date/time in an IANA timezone to epoch milliseconds.
 * Iterates twice so DST offset shifts converge cleanly.
 */
export function wallClockToMs(
  target: { year: number; month: number; day: number; hour: number; minute: number },
  timeZone: string,
): number | null {
  if (!isValidTimeZone(timeZone)) return null;
  const targetUtc = Date.UTC(
    target.year,
    target.month - 1,
    target.day,
    target.hour,
    target.minute,
    0,
    0,
  );
  if (!Number.isFinite(targetUtc)) return null;
  let guess = targetUtc;
  for (let pass = 0; pass < 3; pass++) {
    const actual = msToWallClock(guess, timeZone);
    const actualUtc = Date.UTC(
      actual.year,
      actual.month - 1,
      actual.day,
      actual.hour,
      actual.minute,
      0,
      0,
    );
    const diff = targetUtc - actualUtc;
    if (diff === 0) break;
    guess += diff;
  }
  return guess;
}

/**
 * Build a calendar anchor timestamp in the target timezone.
 * Uses January 2024 (where 2024-01-01 is Monday and all days 1..31 exist),
 * so `anchorAt <= now` always evaluates the very next matching occurrence
 * while preserving exact weekday, day-of-month clamping, and wall-clock time.
 */
export function calendarAnchorMs(
  recurrence: Recurrence,
  params: { hour: number; minute: number; weekday: number; dayOfMonth: number },
  timeZone: string,
  existing?: { schedule: Schedule; timezone: string } | null,
): number | null {
  if (
    existing &&
    existing.schedule.kind === 'calendar' &&
    existing.schedule.recurrence === recurrence &&
    existing.timezone === timeZone
  ) {
    const prev = msToWallClock(existing.schedule.anchorAt, timeZone);
    const sameClock = prev.hour === params.hour && prev.minute === params.minute;
    const sameAnchor =
      recurrence === 'daily'
        ? sameClock
        : recurrence === 'weekly'
          ? sameClock && prev.weekday === params.weekday
          : sameClock && prev.day === params.dayOfMonth;
    if (sameAnchor) return existing.schedule.anchorAt;
  }
  const day =
    recurrence === 'daily'
      ? 1
      : recurrence === 'weekly'
        ? Math.min(7, Math.max(1, Math.trunc(params.weekday)))
        : Math.min(31, Math.max(1, Math.trunc(params.dayOfMonth)));
  return wallClockToMs(
    { year: 2024, month: 1, day, hour: params.hour, minute: params.minute },
    timeZone,
  );
}

export function intervalToUnit(everySeconds: number): { amount: number; unit: IntervalUnit } {
  if (everySeconds > 0 && everySeconds % 86400 === 0) {
    return { amount: everySeconds / 86400, unit: 'days' };
  }
  if (everySeconds > 0 && everySeconds % 3600 === 0) {
    return { amount: everySeconds / 3600, unit: 'hours' };
  }
  if (everySeconds > 0 && everySeconds % 60 === 0) {
    return { amount: everySeconds / 60, unit: 'minutes' };
  }
  return { amount: Math.max(1, everySeconds), unit: 'seconds' };
}

export function unitToSeconds(amount: number, unit: IntervalUnit): number | null {
  if (!Number.isInteger(amount) || amount <= 0) return null;
  const seconds = amount * UNIT_SECONDS[unit];
  if (!Number.isSafeInteger(seconds) || seconds <= 0 || seconds > MAX_INTERVAL_SECONDS) return null;
  return seconds;
}

export function workspaceLabel(path: string | null | undefined): string {
  if (!path) return '';
  return (
    path
      .split(path.startsWith('/') ? '/' : /[\/]/)
      .filter(Boolean)
      .at(-1) ?? path
  );
}

export function isFinishedStatus(status: Status): boolean {
  return status === 'completed' || status === 'expired';
}

export function isClearableFinished(
  task: Pick<AgentScheduledSummary, 'status' | 'pendingFire'>,
): boolean {
  return isFinishedStatus(task.status) && !task.pendingFire;
}

export function countAutomations(
  tasks: readonly AgentScheduledSummary[],
  sessionId: string | null,
) {
  let active = 0;
  let finished = 0;
  let clearableFinished = 0;
  let all = 0;
  for (const task of tasks) {
    if (sessionId && task.sessionId !== sessionId) continue;
    all++;
    if (isFinishedStatus(task.status)) {
      finished++;
      if (!task.pendingFire) clearableFinished++;
    } else {
      active++;
    }
  }
  return { active, finished, clearableFinished, all };
}

export function filterAutomations(
  tasks: readonly AgentScheduledSummary[],
  filter: { tab: AutomationTab; query: string; sessionId: string | null },
): AgentScheduledSummary[] {
  const needle = filter.query.trim().toLowerCase();
  return tasks.filter((task) => {
    if (filter.sessionId && task.sessionId !== filter.sessionId) return false;
    if (filter.tab === 'active' && isFinishedStatus(task.status)) return false;
    if (filter.tab === 'finished' && !isFinishedStatus(task.status)) return false;
    if (!needle) return true;
    const haystacks = [
      task.title,
      task.sessionTitle ?? '',
      workspaceLabel(task.workspacePath),
      task.schedule.kind === 'cron' ? task.schedule.expression : '',
    ];
    return haystacks.some((value) => value.toLowerCase().includes(needle));
  });
}

export function deriveAutomationTitle(title: string, intentBody: string): string {
  const explicit = title.trim();
  if (explicit) return explicit;
  const firstLine =
    intentBody
      .split(/\r?\n/)
      .map((line) => line.trim())
      .find(Boolean) ?? '';
  if (firstLine.length <= 48) return firstLine;
  return `${firstLine.slice(0, 47).trimEnd()}…`;
}

export function isAutomationTargetSession(session: AgentSession): boolean {
  return (
    !session.archived &&
    (session.backend?.kind === 'model' ||
      (session.backend?.kind === 'executor' && session.backend.selection.executor === 'external'))
  );
}

export function createEditorDraft(
  detail: AgentScheduledDetail | null,
  defaultSessionId: string | null,
  localTz: string,
  nowMs: number,
  mode: 'create' | 'edit' | 'duplicate',
): EditorDraft {
  const task = detail?.task;
  const schedule = task?.schedule;
  const effect = task?.effect;
  const timezone = detail?.timezone ?? localTz;
  const defaultFutureClock = msToWallClock(nowMs + 3_600_000, timezone);

  let triggerKind: TriggerKind = 'repeat';
  let repeatKind: RepeatKind = 'daily';
  let onceDate = formatDateValue(defaultFutureClock);
  let onceTime = formatTimeValue(defaultFutureClock);
  let repeatTime = '09:00';
  let repeatWeekday = defaultFutureClock.weekday;
  let repeatDayOfMonth = defaultFutureClock.day;
  let intervalAmount = '30';
  let intervalUnit: IntervalUnit = 'minutes';
  let intervalCadence: IntervalCadence = 'fixed';
  let cronExpression = '0 9 * * 1-5';
  let scriptSource = '';
  let scriptIntervalAmount = '1';
  let scriptIntervalUnit: IntervalUnit = 'minutes';

  if (schedule) {
    switch (schedule.kind) {
      case 'once': {
        triggerKind = 'once';
        const effectiveAt =
          mode === 'duplicate' && schedule.runAt <= nowMs ? nowMs + 3_600_000 : schedule.runAt;
        const clock = msToWallClock(effectiveAt, timezone);
        onceDate = formatDateValue(clock);
        onceTime = formatTimeValue(clock);
        break;
      }
      case 'interval': {
        triggerKind = 'repeat';
        repeatKind = 'interval';
        const decomposed = intervalToUnit(schedule.everySeconds);
        intervalAmount = String(decomposed.amount);
        intervalUnit = decomposed.unit;
        intervalCadence = schedule.cadence ?? 'fixed';
        break;
      }
      case 'calendar': {
        triggerKind = 'repeat';
        repeatKind = schedule.recurrence;
        const clock = msToWallClock(schedule.anchorAt, timezone);
        repeatTime = formatTimeValue(clock);
        repeatWeekday = clock.weekday;
        repeatDayOfMonth = clock.day;
        break;
      }
      case 'cron': {
        triggerKind = 'cron';
        cronExpression = schedule.expression;
        break;
      }
      case 'script': {
        triggerKind = 'script';
        scriptSource = schedule.source;
        const decomposed = intervalToUnit(schedule.everySeconds ?? 60);
        scriptIntervalAmount = String(decomposed.amount);
        scriptIntervalUnit = decomposed.unit;
        break;
      }
    }
  }

  let expiresDate = '';
  let expiresTime = '23:59';
  if (task?.expiresAt != null && (mode === 'edit' || task.expiresAt > nowMs)) {
    const expClock = msToWallClock(task.expiresAt, timezone);
    expiresDate = formatDateValue(expClock);
    expiresTime = formatTimeValue(expClock);
  }

  const deliveryMode: DeliveryMode = effect?.kind === 'agent_run' ? 'new_session' : 'same_session';
  const busyBehavior: AutomationDelivery =
    effect?.kind === 'session'
      ? (effect.delivery ?? 'steering')
      : effect?.kind === 'executor_session'
        ? 'followup'
        : 'steering';

  return {
    title: task?.title ?? '',
    intentBody: task?.intent.body ?? '',
    sessionId: effect?.target.sessionId ?? defaultSessionId,
    deliveryMode,
    busyBehavior,
    triggerKind,
    repeatKind,
    onceDate,
    onceTime,
    repeatTime,
    repeatWeekday,
    repeatDayOfMonth,
    intervalAmount,
    intervalUnit,
    intervalCadence,
    cronExpression,
    scriptSource,
    scriptIntervalAmount,
    scriptIntervalUnit,
    timezone,
    misfire: detail?.misfire ?? 'skip',
    maxFires: task?.maxFires != null ? String(task.maxFires) : '',
    expiresDate,
    expiresTime,
  };
}

export function isDraftDirty(current: EditorDraft, initial: EditorDraft): boolean {
  return (Object.keys(initial) as (keyof EditorDraft)[]).some(
    (key) => current[key] !== initial[key],
  );
}

export function buildDraftSchedule(
  draft: EditorDraft,
  existing: { schedule: Schedule; timezone: string } | null,
  nowMs: number,
): { schedule: Schedule; errors: DraftErrors } | { schedule: null; errors: DraftErrors } {
  const errors: DraftErrors = {};
  const timezone = draft.timezone.trim();
  if (!isValidTimeZone(timezone)) {
    errors.timezone = 'Enter a valid time zone';
    return { schedule: null, errors };
  }

  switch (draft.triggerKind) {
    case 'once': {
      const date = parseDateInput(draft.onceDate);
      const time = parseTimeInput(draft.onceTime);
      if (!date) errors.onceDate = 'Enter a valid date';
      if (!time) errors.onceTime = 'Enter a valid time';
      if (!date || !time) return { schedule: null, errors };
      const runAt = wallClockToMs({ ...date, ...time }, timezone);
      if (runAt === null) {
        errors.onceDate = 'Enter a valid date';
        return { schedule: null, errors };
      }
      if (runAt <= nowMs) {
        errors.onceTime = 'Automation time must be in the future';
        return { schedule: null, errors };
      }
      return { schedule: { kind: 'once', runAt }, errors };
    }
    case 'repeat': {
      if (draft.repeatKind === 'interval') {
        const amount = Number(draft.intervalAmount.trim());
        if (!Number.isInteger(amount) || amount <= 0) {
          errors.intervalAmount = 'Enter a positive interval';
          return { schedule: null, errors };
        }
        const everySeconds = unitToSeconds(amount, draft.intervalUnit);
        if (everySeconds === null) {
          errors.intervalAmount = 'Interval is too large';
          return { schedule: null, errors };
        }
        return {
          schedule: {
            kind: 'interval',
            everySeconds,
            startAt: existing?.schedule.kind === 'interval' ? existing.schedule.startAt : nowMs,
            ...(draft.intervalCadence !== 'fixed' ? { cadence: draft.intervalCadence } : {}),
          },
          errors,
        };
      }
      const time = parseTimeInput(draft.repeatTime);
      if (!time) {
        errors.repeatTime = 'Enter a valid time';
        return { schedule: null, errors };
      }
      if (
        draft.repeatKind === 'monthly' &&
        (!Number.isInteger(draft.repeatDayOfMonth) ||
          draft.repeatDayOfMonth < 1 ||
          draft.repeatDayOfMonth > 31)
      ) {
        errors.repeatDayOfMonth = 'Enter a day between 1 and 31';
        return { schedule: null, errors };
      }
      const anchorAt = calendarAnchorMs(
        draft.repeatKind,
        {
          hour: time.hour,
          minute: time.minute,
          weekday: draft.repeatWeekday,
          dayOfMonth: draft.repeatDayOfMonth,
        },
        timezone,
        existing,
      );
      if (anchorAt === null) {
        errors.repeatTime = 'Enter a valid time';
        return { schedule: null, errors };
      }
      return {
        schedule: {
          kind: 'calendar',
          recurrence: draft.repeatKind,
          anchorAt,
        },
        errors,
      };
    }
    case 'cron': {
      const expression = draft.cronExpression.trim();
      if (!expression) {
        errors.cronExpression = 'Enter a cron expression';
        return { schedule: null, errors };
      }
      return {
        schedule: {
          kind: 'cron',
          expression,
          startAt: existing?.schedule.kind === 'cron' ? existing.schedule.startAt : nowMs,
        },
        errors,
      };
    }
    case 'script': {
      if (!draft.scriptSource.trim()) {
        errors.scriptSource = 'Enter a script condition';
      }
      const amount = Number(draft.scriptIntervalAmount.trim());
      let everySeconds: number | null = null;
      if (!Number.isInteger(amount) || amount <= 0) {
        errors.scriptIntervalAmount = 'Enter a positive interval';
      } else {
        everySeconds = unitToSeconds(amount, draft.scriptIntervalUnit);
        if (everySeconds === null) errors.scriptIntervalAmount = 'Interval is too large';
      }
      if (Object.keys(errors).length > 0 || everySeconds === null) {
        return { schedule: null, errors };
      }
      return {
        schedule: {
          kind: 'script',
          source: draft.scriptSource,
          everySeconds,
          startAt: existing?.schedule.kind === 'script' ? existing.schedule.startAt : nowMs,
        },
        errors,
      };
    }
  }
}

export function validateAndBuildInput(
  draft: EditorDraft,
  session: AgentSession | undefined,
  existing: AgentScheduledDetail | null,
  nowMs: number,
): { input: AgentScheduledInput; errors: DraftErrors } | { input: null; errors: DraftErrors } {
  const errors: DraftErrors = {};
  if (!draft.intentBody.trim()) {
    errors.intentBody = 'Automation message required';
  }
  const backend = session?.backend;
  if (!session || !backend) {
    errors.sessionId = 'Choose a target conversation';
  }

  const scheduleResult = buildDraftSchedule(
    draft,
    existing ? { schedule: existing.task.schedule, timezone: existing.timezone } : null,
    nowMs,
  );
  Object.assign(errors, scheduleResult.errors);

  let maxFires: number | undefined;
  const rawMax = draft.maxFires.trim();
  if (rawMax) {
    const parsed = Number(rawMax);
    if (!Number.isInteger(parsed) || parsed <= 0 || parsed > MAX_INTERVAL_SECONDS) {
      errors.maxFires = 'Enter a positive fire limit';
    } else {
      maxFires = parsed;
    }
  }

  let expiresAt: number | undefined;
  const rawExpires = draft.expiresDate.trim();
  if (rawExpires) {
    const date = parseDateInput(rawExpires);
    const time = parseTimeInput(draft.expiresTime || '23:59');
    if (!date || !time) {
      errors.expiresDate = 'Enter a valid date';
    } else if (isValidTimeZone(draft.timezone)) {
      const ms = wallClockToMs({ ...date, ...time }, draft.timezone.trim());
      if (ms === null) {
        errors.expiresDate = 'Enter a valid date';
      } else if (ms <= nowMs) {
        errors.expiresDate = 'Expiry time must be in the future';
      } else {
        expiresAt = ms;
      }
    }
  }

  if (Object.keys(errors).length > 0 || !scheduleResult.schedule || !session || !backend) {
    return { input: null, errors };
  }

  const target = {
    sessionId: session.id,
    workspace: session.workspace,
    permissions: session.permissions,
    boundaryRevision: session.boundaryRevision,
    binding: session.binding,
  };
  const effect: AgentScheduledEffect =
    backend.kind === 'executor'
      ? { kind: 'executor_session', target, selection: backend.selection }
      : draft.deliveryMode === 'new_session'
        ? {
            kind: 'agent_run',
            target,
            model: toModelSelection(backend),
            thinkingLevel: backend.thinkingLevel,
          }
        : {
            kind: 'session',
            delivery: draft.busyBehavior,
            target,
            model: toModelSelection(backend),
            thinkingLevel: backend.thinkingLevel,
          };

  return {
    input: {
      timezone: draft.timezone.trim(),
      misfire: draft.misfire,
      task: {
        title: deriveAutomationTitle(draft.title, draft.intentBody),
        intentBody: draft.intentBody,
        effect,
        schedule: scheduleResult.schedule,
        ...(maxFires !== undefined ? { maxFires } : {}),
        ...(expiresAt !== undefined ? { expiresAt } : {}),
      },
    },
    errors: {},
  };
}
