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
  AgentScheduleSummary,
  AgentScheduledDetail,
  AgentScheduledEffect,
  AgentScheduledInput,
  AgentScheduledSummary,
  AgentSession,
  AutomationDelivery,
  IntervalCadence,
  Misfire,
  Outcome,
  Recurrence,
  Schedule,
  Status,
} from '../../../../packages/plugin-sdk/src/generated/runtime';
import { pathBasename } from './pathUtils.ts';
import { formatRoomPreviewText } from './roomMessage.ts';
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
  mentions: string[];
}

export type AutomationEditorMode = 'create' | 'edit' | 'duplicate';

export interface StoredAutomationDraft {
  rootId: string;
  mode: AutomationEditorMode;
  taskId: string | null;
  taskRevision: number | null;
  draft: EditorDraft;
}

const AUTOMATION_DRAFT_PREFIX = 'maka.automations.editorDraft.v2:';

export function automationDraftKey(
  rootId: string,
  mode: AutomationEditorMode,
  taskId: string | null,
): string {
  return `${AUTOMATION_DRAFT_PREFIX}${JSON.stringify([rootId, mode, taskId])}`;
}

export function parseAutomationDraftKey(
  key: string,
): { rootId: string; mode: AutomationEditorMode; taskId: string | null } | null {
  if (!key.startsWith(AUTOMATION_DRAFT_PREFIX)) return null;
  try {
    const value = JSON.parse(key.slice(AUTOMATION_DRAFT_PREFIX.length)) as unknown;
    if (!Array.isArray(value) || value.length !== 3) return null;
    const [rootId, mode, taskId] = value;
    if (typeof rootId !== 'string') return null;
    if (mode !== 'create' && mode !== 'edit' && mode !== 'duplicate') return null;
    if (taskId !== null && typeof taskId !== 'string') return null;
    return { rootId, mode, taskId };
  } catch {
    return null;
  }
}

export function parseStoredAutomationDraft(raw: string | null): StoredAutomationDraft | null {
  if (!raw) return null;
  try {
    const value = JSON.parse(raw) as Partial<StoredAutomationDraft> | null;
    if (!value || typeof value !== 'object' || !value.draft || typeof value.draft !== 'object') {
      return null;
    }
    if (typeof value.rootId !== 'string') return null;
    if (value.mode !== 'create' && value.mode !== 'edit' && value.mode !== 'duplicate') {
      return null;
    }
    if (value.taskId !== null && typeof value.taskId !== 'string') return null;
    if (value.taskRevision !== null && typeof value.taskRevision !== 'number') return null;
    const draft = value.draft as Partial<EditorDraft>;
    if (
      typeof draft.title !== 'string' ||
      typeof draft.intentBody !== 'string' ||
      typeof draft.triggerKind !== 'string' ||
      typeof draft.timezone !== 'string' ||
      typeof draft.scriptSource !== 'string'
    ) {
      return null;
    }
    return {
      rootId: value.rootId,
      mode: value.mode,
      taskId: value.taskId,
      taskRevision: value.taskRevision,
      draft: { ...draft } as EditorDraft,
    };
  } catch {
    return null;
  }
}

export function restorableAutomationDraft(
  saved: StoredAutomationDraft | null,
  rootId: string,
  mode: AutomationEditorMode,
  taskId: string | null,
  taskRevision: number | null,
): EditorDraft | null {
  if (!saved || saved.rootId !== rootId || saved.mode !== mode || saved.taskId !== taskId) {
    return null;
  }
  if (mode !== 'create' && saved.taskRevision !== taskRevision) return null;
  return saved.draft;
}

export function shouldDiscardAutomationDraft(
  saved: StoredAutomationDraft | null,
  rootId: string,
  mode: AutomationEditorMode,
  taskId: string | null,
  taskRevision: number | null,
): boolean {
  if (!saved || saved.rootId !== rootId || saved.mode !== mode || saved.taskId !== taskId) {
    return false;
  }
  if (mode === 'create') return true;
  if (saved.taskRevision === null || taskRevision === null) return true;
  return saved.taskRevision <= taskRevision;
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
  | 'Scheduled message required'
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

// Keep in sync with products/maka/workbench/app/nsh.json "timeZones".
export const BUNDLED_TIME_ZONES = [
  'UTC',
  'Asia/Shanghai',
  'Asia/Singapore',
  'Asia/Tokyo',
  'Asia/Seoul',
  'Asia/Hong_Kong',
  'Asia/Taipei',
  'Asia/Kolkata',
  'Asia/Bangkok',
  'Asia/Dubai',
  'Europe/London',
  'Europe/Berlin',
  'Europe/Paris',
  'Europe/Amsterdam',
  'Europe/Zurich',
  'Europe/Madrid',
  'Europe/Rome',
  'Europe/Stockholm',
  'America/New_York',
  'America/Chicago',
  'America/Denver',
  'America/Los_Angeles',
  'America/Toronto',
  'America/Sao_Paulo',
  'America/Mexico_City',
  'Australia/Sydney',
  'Australia/Melbourne',
  'Pacific/Auckland',
] as const;

export function localTimeZone(): string {
  try {
    return new Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
  } catch {
    return 'UTC';
  }
}

export type ScheduleStatusLabelKey =
  | 'Schedule active'
  | 'Schedule paused'
  | 'Schedule expired'
  | 'Completed';

export function scheduleStatusLabelKey(status: Status): ScheduleStatusLabelKey {
  switch (status) {
    case 'paused':
      return 'Schedule paused';
    case 'expired':
      return 'Schedule expired';
    case 'completed':
      return 'Completed';
    default:
      return 'Schedule active';
  }
}

export type ScheduleOutcomeLabelKey = 'Run succeeded' | 'Run failed' | 'Run blocked';

export function scheduleOutcomeLabelKey(outcome: Outcome): ScheduleOutcomeLabelKey {
  switch (outcome) {
    case 'failed':
      return 'Run failed';
    case 'blocked':
      return 'Run blocked';
    default:
      return 'Run succeeded';
  }
}

type Translate = (key: string, values?: Readonly<Record<string, string | number>>) => string;

const SCHEDULE_WEEKDAY_KEYS = [
  'Weekday Mon short',
  'Weekday Tue short',
  'Weekday Wed short',
  'Weekday Thu short',
  'Weekday Fri short',
  'Weekday Sat short',
  'Weekday Sun short',
] as const;

const INTERVAL_UNIT_KEYS: Record<IntervalUnit, string> = {
  seconds: 'Unit seconds',
  minutes: 'Unit minutes',
  hours: 'Unit hours',
  days: 'Unit days',
};

export function formatIntervalTextLocalized(everySeconds: number, t: Translate): string {
  const { amount, unit } = intervalToUnit(everySeconds);
  return t('Every {amount} {unit}', { amount, unit: t(INTERVAL_UNIT_KEYS[unit]) });
}

export function formatDateTimeLocalized(at: number, locale: string, timeZone?: string): string {
  const effectiveTz = timeZone && isValidTimeZone(timeZone) ? timeZone : undefined;
  try {
    return new Date(at).toLocaleString(locale, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
      hourCycle: 'h23',
      ...(effectiveTz ? { timeZone: effectiveTz } : {}),
    });
  } catch {
    return new Date(at).toLocaleString(locale, {
      dateStyle: 'medium',
      timeStyle: 'short',
    });
  }
}

export function formatScheduleCaptionLocalized(
  schedule: AgentScheduleSummary | Schedule,
  timeZone: string,
  localTz: string,
  locale: string,
  t: Translate,
): string {
  const tzSupported = isValidTimeZone(timeZone);
  let base = '';
  let showZoneTag = Boolean(timeZone && timeZone !== localTz);
  switch (schedule.kind) {
    case 'once':
      if (tzSupported) {
        base = t('Once · {time}', {
          time: formatDateTimeLocalized(schedule.runAt, locale, timeZone),
        });
      } else {
        base = t('Once · {time}', { time: formatDateTimeLocalized(schedule.runAt, locale) });
        showZoneTag = false;
      }
      break;
    case 'interval':
      base =
        schedule.cadence === 'after_completion'
          ? `${formatIntervalTextLocalized(schedule.everySeconds, t)} · ${t('After completion')}`
          : formatIntervalTextLocalized(schedule.everySeconds, t);
      break;
    case 'calendar': {
      const clock = msToWallClock(schedule.anchorAt, timeZone);
      if (!clock) {
        base =
          schedule.recurrence === 'daily'
            ? t('Daily schedule')
            : schedule.recurrence === 'weekly'
              ? t('Weekly schedule')
              : t('Monthly schedule');
        break;
      }
      const time = formatTimeValue(clock);
      if (schedule.recurrence === 'daily') {
        base = t('Daily at {time}', { time });
      } else if (schedule.recurrence === 'weekly') {
        const day = t(SCHEDULE_WEEKDAY_KEYS[Math.max(0, Math.min(6, clock.weekday - 1))]);
        base = t('Weekly on {day} at {time}', { day, time });
      } else {
        base = t('Monthly on day {day} at {time}', { day: clock.day, time });
      }
      break;
    }
    case 'cron':
      base = `Cron · ${schedule.expression}`;
      break;
    case 'script':
      base = t('Script · {interval}', {
        interval: formatIntervalTextLocalized(schedule.everySeconds ?? 60, t),
      });
      break;
  }
  return showZoneTag ? `${base} (${timeZone})` : base;
}

const tzValidityCache = new Map<string, boolean>();
export function isValidTimeZone(timeZone: string): boolean {
  const trimmed = timeZone.trim();
  if (!trimmed) return false;
  const cached = tzValidityCache.get(trimmed);
  if (cached !== undefined) return cached;
  let valid = false;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: trimmed }).format(0);
    valid = true;
  } catch {
    valid = false;
  }
  tzValidityCache.set(trimmed, valid);
  return valid;
}

let cachedTimeZones: readonly string[] | null = null;
export function supportedTimeZones(): readonly string[] {
  if (cachedTimeZones) return cachedTimeZones;
  try {
    const intl = Intl as typeof Intl & { supportedValuesOf?: (key: string) => string[] };
    const values = intl.supportedValuesOf?.('timeZone');
    if (values && values.length > 0) {
      const merged = values.includes('UTC') ? values : ['UTC', ...values];
      cachedTimeZones = merged.filter((zone) => isValidTimeZone(zone));
      if (cachedTimeZones.length > 0) return cachedTimeZones;
    }
  } catch {
    // Fall back to runtime-probed bundled zones below.
  }
  const candidates = new Set<string>([localTimeZone(), ...BUNDLED_TIME_ZONES]);
  const verified = [...candidates].filter((zone) => isValidTimeZone(zone));
  cachedTimeZones = verified.length > 0 ? verified : ['UTC'];
  return cachedTimeZones;
}

/**
 * Convert epoch ms into wall-clock parts in the exact requested IANA timezone.
 * Returns null if the current JS runtime does not support that timezone — never
 * silently substitutes UTC while keeping a foreign timezone label.
 */
export function msToWallClock(ms: number, timeZone: string): WallClock | null {
  if (!isValidTimeZone(timeZone)) return null;
  try {
    const parts = new Intl.DateTimeFormat('en-US', {
      timeZone: timeZone.trim(),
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
  } catch {
    return null;
  }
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

function wallClockOffsetMs(epochMs: number, timeZone: string): number | null {
  const clock = msToWallClock(epochMs, timeZone);
  if (!clock) return null;
  const wallUtc = Date.UTC(clock.year, clock.month - 1, clock.day, clock.hour, clock.minute, 0, 0);
  // Strip sub-minute remainder from epochMs so offset is exact to the minute.
  const roundedEpoch = Math.floor(epochMs / 60_000) * 60_000;
  return wallUtc - roundedEpoch;
}

function matchesWallClock(
  clock: WallClock | null,
  target: { year: number; month: number; day: number; hour: number; minute: number },
): boolean {
  return (
    clock !== null &&
    clock.year === target.year &&
    clock.month === target.month &&
    clock.day === target.day &&
    clock.hour === target.hour &&
    clock.minute === target.minute
  );
}

/**
 * Convert a wall-clock date/time in an IANA timezone to epoch milliseconds.
 * - Rejects nonexistent DST spring-forward gaps (returns null).
 * - Resolves ambiguous DST fall-back folds deterministically to the earliest
 *   occurrence (matching Rust jiff Disambiguation::Compatible).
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

  // Converge a midpoint estimate so +/- 3h probes straddle any DST transition
  // regardless of the timezone's base UTC offset (-12h .. +14h).
  let mid = targetUtc;
  for (let pass = 0; pass < 2; pass++) {
    const off = wallClockOffsetMs(mid, timeZone);
    if (off === null) return null;
    mid = targetUtc - off;
  }

  const probeSpan = 3 * 3_600_000;
  const candidates = new Set<number>();
  for (const probe of [mid - probeSpan, mid, mid + probeSpan]) {
    const off = wallClockOffsetMs(probe, timeZone);
    if (off !== null) candidates.add(targetUtc - off);
  }

  const matches = [...candidates]
    .sort((a, b) => a - b)
    .filter((candidate) => matchesWallClock(msToWallClock(candidate, timeZone), target));

  return matches[0] ?? null;
}

/**
 * Build a calendar anchor timestamp in the target timezone.
 * Uses January 2024 (where 2024-01-01 is Monday and all days 1..31 exist),
 * so `anchorAt <= now` always evaluates the very next matching occurrence
 * while preserving exact weekday, day-of-month clamping, and wall-clock time.
 */
function canPreserveOriginalInstant(existingTimezone: string, targetTimezone: string): boolean {
  return (
    existingTimezone === targetTimezone ||
    (!isValidTimeZone(existingTimezone) && isValidTimeZone(targetTimezone))
  );
}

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
    canPreserveOriginalInstant(existing.timezone, timeZone)
  ) {
    const prev = msToWallClock(existing.schedule.anchorAt, timeZone);
    if (prev) {
      const sameClock = prev.hour === params.hour && prev.minute === params.minute;
      const sameAnchor =
        recurrence === 'daily'
          ? sameClock
          : recurrence === 'weekly'
            ? sameClock && prev.weekday === params.weekday
            : sameClock && prev.day === params.dayOfMonth;
      if (sameAnchor) return existing.schedule.anchorAt;
    }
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
  return pathBasename(path);
}

export function isFinishedStatus(status: Status): boolean {
  return status === 'completed' || status === 'expired';
}

export function isClearableFinished(
  task: Pick<AgentScheduledSummary, 'status' | 'pendingFire'>,
): boolean {
  return isFinishedStatus(task.status) && !task.pendingFire;
}

export function hasActiveAutomationSearch(query: string): boolean {
  return query.trim().length > 0;
}

export function canBulkClearFinishedAutomations(state: {
  loading: boolean;
  pending: boolean;
  tab: AutomationTab;
  clearableFinished: number;
  search: string;
}): boolean {
  return (
    !state.loading &&
    !state.pending &&
    state.tab !== 'active' &&
    state.clearableFinished > 0 &&
    !hasActiveAutomationSearch(state.search)
  );
}

export function shouldResetClearFinishedConfirmation(state: {
  current: { sessionId: string | null } | null;
  sessionId: string | null;
  loading: boolean;
  tab: AutomationTab;
  clearableFinished: number;
  search: string;
}): boolean {
  return (
    state.loading ||
    state.clearableFinished === 0 ||
    state.tab === 'active' ||
    hasActiveAutomationSearch(state.search) ||
    (state.current !== null && state.current.sessionId !== state.sessionId)
  );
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
      task.homeRoomTitle ?? '',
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
  const fallbackZone = isValidTimeZone(localTz) ? localTz : 'UTC';
  const rawTimezone = detail?.timezone ?? fallbackZone;
  // When duplicating a task whose saved timezone isn't supported locally, switch to localTz
  // so the user starts from a valid, editable timezone; in edit mode preserve the stored zone
  // so editing title/message never mutates an unsupported foreign schedule.
  const timezone =
    mode === 'duplicate' && !isValidTimeZone(rawTimezone) ? fallbackZone : rawTimezone;
  const tzSupported = isValidTimeZone(timezone);
  const defaultFutureClock =
    msToWallClock(nowMs + 3_600_000, tzSupported ? timezone : fallbackZone) ??
    msToWallClock(nowMs + 3_600_000, 'UTC')!;

  let triggerKind: TriggerKind = 'repeat';
  let repeatKind: RepeatKind = 'daily';
  let onceDate = tzSupported ? formatDateValue(defaultFutureClock) : '';
  let onceTime = tzSupported ? formatTimeValue(defaultFutureClock) : '';
  let repeatTime = tzSupported ? '09:00' : '';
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
        if (clock) {
          onceDate = formatDateValue(clock);
          onceTime = formatTimeValue(clock);
        } else {
          onceDate = '';
          onceTime = '';
        }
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
        if (clock) {
          repeatTime = formatTimeValue(clock);
          repeatWeekday = clock.weekday;
          repeatDayOfMonth = clock.day;
        } else {
          // Sentinel 0 marks foreign-TZ weekday/day unknown locally so editing them cannot be silently dropped.
          repeatTime = '';
          repeatWeekday = 0;
          repeatDayOfMonth = 0;
        }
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
    if (expClock) {
      expiresDate = formatDateValue(expClock);
      expiresTime = formatTimeValue(expClock);
    }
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
    sessionId:
      effect?.kind === 'room_message'
        ? effect.roomId
        : (effect?.target.sessionId ?? defaultSessionId),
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
    mentions: effect?.kind === 'room_message' ? [...(effect.mentions ?? [])] : [],
  };
}

export function applyDraftTimeZoneChange(
  draft: EditorDraft,
  timezone: string,
  existing: AgentScheduledDetail | null,
  mode: 'create' | 'edit' | 'duplicate',
  nowMs: number,
): EditorDraft {
  const prevUnsupported = !isValidTimeZone(draft.timezone);
  const nextSupported = isValidTimeZone(timezone);
  if (!prevUnsupported || !nextSupported) {
    return { ...draft, timezone };
  }

  const next: EditorDraft = { ...draft, timezone };
  const task = existing?.task ?? null;
  const schedule = task?.schedule ?? null;

  if (schedule?.kind === 'once') {
    const effectiveAt =
      mode === 'duplicate' && schedule.runAt <= nowMs ? nowMs + 3_600_000 : schedule.runAt;
    const clock = msToWallClock(effectiveAt, timezone);
    if (clock) {
      if (!next.onceDate.trim()) next.onceDate = formatDateValue(clock);
      if (!next.onceTime.trim()) next.onceTime = formatTimeValue(clock);
    }
  } else if (schedule?.kind === 'calendar') {
    const clock = msToWallClock(schedule.anchorAt, timezone);
    if (clock) {
      if (!next.repeatTime.trim()) next.repeatTime = formatTimeValue(clock);
      if (next.repeatWeekday === 0) next.repeatWeekday = clock.weekday;
      if (next.repeatDayOfMonth === 0) next.repeatDayOfMonth = clock.day;
    }
  }

  if (
    task?.expiresAt != null &&
    (mode === 'edit' || task.expiresAt > nowMs) &&
    !next.expiresDate.trim()
  ) {
    const expClock = msToWallClock(task.expiresAt, timezone);
    if (expClock) {
      next.expiresDate = formatDateValue(expClock);
      next.expiresTime = formatTimeValue(expClock);
    }
  }

  const fallback =
    msToWallClock(nowMs + 3_600_000, timezone) ?? msToWallClock(nowMs + 3_600_000, 'UTC')!;
  if (!next.onceDate.trim()) next.onceDate = formatDateValue(fallback);
  if (!next.onceTime.trim()) next.onceTime = formatTimeValue(fallback);
  if (!next.repeatTime.trim()) next.repeatTime = '09:00';
  if (next.repeatWeekday === 0) next.repeatWeekday = fallback.weekday;
  if (next.repeatDayOfMonth === 0) next.repeatDayOfMonth = fallback.day;
  return next;
}

export function isDraftDirty(current: EditorDraft, initial: EditorDraft): boolean {
  return (Object.keys(initial) as (keyof EditorDraft)[]).some((key) => {
    if (key === 'mentions') {
      const next = current.mentions;
      const prev = initial.mentions;
      return next.length !== prev.length || next.some((id) => !prev.includes(id));
    }
    return current[key] !== initial[key];
  });
}

export function buildDraftSchedule(
  draft: EditorDraft,
  existing: { schedule: Schedule; timezone: string } | null,
  nowMs: number,
): { schedule: Schedule; errors: DraftErrors } | { schedule: null; errors: DraftErrors } {
  const errors: DraftErrors = {};
  const timezone = draft.timezone.trim();
  const tzValid = isValidTimeZone(timezone);
  const preservedForeignTz = Boolean(existing && timezone === existing.timezone && !tzValid);

  if (!tzValid && !preservedForeignTz) {
    errors.timezone = 'Enter a valid time zone';
    return { schedule: null, errors };
  }

  switch (draft.triggerKind) {
    case 'once': {
      // Preserve exact original epoch (seconds, ms, and DST fold) when date/time match
      // the original instant in this timezone (same timezone or projected from an unsupported timezone).
      if (
        existing?.schedule.kind === 'once' &&
        canPreserveOriginalInstant(existing.timezone, timezone)
      ) {
        const origClock = msToWallClock(existing.schedule.runAt, timezone);
        const unchanged =
          (origClock !== null &&
            draft.onceDate.trim() === formatDateValue(origClock) &&
            draft.onceTime.trim() === formatTimeValue(origClock)) ||
          (origClock === null &&
            timezone === existing.timezone &&
            !draft.onceDate.trim() &&
            !draft.onceTime.trim());
        if (unchanged) {
          if (existing.schedule.runAt <= nowMs) {
            errors.onceTime = 'Automation time must be in the future';
            return { schedule: null, errors };
          }
          return { schedule: { kind: 'once', runAt: existing.schedule.runAt }, errors };
        }
      }
      if (!tzValid) {
        errors.timezone = 'Enter a valid time zone';
        return { schedule: null, errors };
      }
      const date = parseDateInput(draft.onceDate);
      const time = parseTimeInput(draft.onceTime);
      if (!date) errors.onceDate = 'Enter a valid date';
      if (!time) errors.onceTime = 'Enter a valid time';
      if (!date || !time) return { schedule: null, errors };
      const runAt = wallClockToMs({ ...date, ...time }, timezone);
      if (runAt === null) {
        errors.onceTime = 'Enter a valid time';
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
      // Preserve foreign-timezone calendar anchor ONLY when user did not touch time, weekday, or day-of-month.
      if (
        preservedForeignTz &&
        existing?.schedule.kind === 'calendar' &&
        existing.schedule.recurrence === draft.repeatKind &&
        !draft.repeatTime.trim() &&
        draft.repeatWeekday === 0 &&
        draft.repeatDayOfMonth === 0
      ) {
        return { schedule: existing.schedule, errors };
      }
      if (!tzValid) {
        errors.timezone = 'Enter a valid time zone';
        return { schedule: null, errors };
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

function validateTaskLimits(
  draft: EditorDraft,
  existing: AgentScheduledDetail | null,
  nowMs: number,
): { errors: DraftErrors; maxFires?: number; expiresAt?: number } {
  const errors: DraftErrors = {};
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
  const rawExpiresTime = draft.expiresTime.trim() || '23:59';
  const trimmedTz = draft.timezone.trim();
  const origExpires = existing?.task.expiresAt ?? null;
  if (origExpires != null && existing && canPreserveOriginalInstant(existing.timezone, trimmedTz)) {
    const origExpClock = msToWallClock(origExpires, trimmedTz);
    const unchangedExpiry =
      (origExpClock !== null &&
        rawExpires === formatDateValue(origExpClock) &&
        rawExpiresTime === formatTimeValue(origExpClock)) ||
      (origExpClock === null && trimmedTz === existing.timezone && !rawExpires);
    if (unchangedExpiry) {
      if (origExpires <= nowMs) {
        errors.expiresDate = 'Expiry time must be in the future';
      } else {
        expiresAt = origExpires;
      }
    }
  }
  if (expiresAt === undefined && !errors.expiresDate && rawExpires) {
    const date = parseDateInput(rawExpires);
    const time = parseTimeInput(rawExpiresTime);
    if (!date || !time) {
      errors.expiresDate = 'Enter a valid date';
    } else if (!isValidTimeZone(trimmedTz)) {
      errors.timezone = 'Enter a valid time zone';
    } else {
      const ms = wallClockToMs({ ...date, ...time }, trimmedTz);
      if (ms === null) {
        errors.expiresDate = 'Enter a valid date';
      } else if (ms <= nowMs) {
        errors.expiresDate = 'Expiry time must be in the future';
      } else {
        expiresAt = ms;
      }
    }
  }
  return { errors, maxFires, expiresAt };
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
  const limits = validateTaskLimits(draft, existing, nowMs);
  Object.assign(errors, limits.errors);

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
        ...(limits.maxFires !== undefined ? { maxFires: limits.maxFires } : {}),
        ...(limits.expiresAt !== undefined ? { expiresAt: limits.expiresAt } : {}),
      },
    },
    errors: {},
  };
}

export function validateAndBuildRoomInput(
  draft: EditorDraft,
  roomId: string,
  existing: AgentScheduledDetail | null,
  nowMs: number,
): { input: AgentScheduledInput; errors: DraftErrors } | { input: null; errors: DraftErrors } {
  const errors: DraftErrors = {};
  if (!draft.intentBody.trim()) {
    errors.intentBody = 'Scheduled message required';
  }
  if (!roomId.trim()) {
    errors.sessionId = 'Choose a target conversation';
  }
  const scheduleResult = buildDraftSchedule(
    draft,
    existing ? { schedule: existing.task.schedule, timezone: existing.timezone } : null,
    nowMs,
  );
  Object.assign(errors, scheduleResult.errors);
  const limits = validateTaskLimits(draft, existing, nowMs);
  Object.assign(errors, limits.errors);
  if (Object.keys(errors).length > 0 || !scheduleResult.schedule || !roomId.trim()) {
    return { input: null, errors };
  }
  const mentions = [...new Set(draft.mentions)];
  return {
    input: {
      timezone: draft.timezone.trim(),
      misfire: draft.misfire,
      task: {
        title: deriveAutomationTitle(draft.title, formatRoomPreviewText(draft.intentBody)),
        intentBody: draft.intentBody,
        effect: {
          kind: 'room_message',
          roomId,
          ...(mentions.length > 0 ? { mentions } : {}),
        },
        schedule: scheduleResult.schedule,
        ...(limits.maxFires !== undefined ? { maxFires: limits.maxFires } : {}),
        ...(limits.expiresAt !== undefined ? { expiresAt: limits.expiresAt } : {}),
      },
    },
    errors: {},
  };
}
